"""Classify manifest edits with provable ownership. Anything else is broad."""

import re
import sys
import tomllib
from pathlib import Path


# The testing feature has a dedicated Standard suite and no production or
# generated-application callers. Other features cross existing suite boundaries.
ISOLATED = {"testing"}


def require(condition):
    if not condition:
        raise ValueError("unclassified Cargo change")


def changed(before, after):
    return {key for key in before.keys() | after.keys() if before.get(key) != after.get(key)}


def read(directory, name):
    return tomllib.loads((directory / name).read_text())


def feature_impact(before, after, dependencies):
    impact = set()
    for name in changed(before, after):
        require(name in ISOLATED)
        impact.add(name)

    # A mapped feature is only independently selectable when no other
    # feature enables it. Optional dependency aliases may also be features.
    for features in (before, after):
        for name, entries in features.items():
            for entry in entries:
                prefix = entry.removeprefix("dep:").split("/", 1)[0].removesuffix("?")
                if prefix in dependencies:
                    impact.add(name)
                require(prefix not in ISOLATED or prefix == name)
    require(impact <= ISOLATED)
    return impact


def lock_impact(before, after, root, dependencies, local):
    def normalize(lock):
        packages = lock.pop("package")
        roots = [package for package in packages if package["name"] == root]
        require(len(roots) == 1 and "source" not in roots[0])
        for package in packages:
            names = {edge.split()[0] for edge in package.get("dependencies", [])}
            if package is not roots[0]:
                require(not names & local)
                continue
            package["dependencies"] = [
                edge for edge in package.get("dependencies", []) if edge.split()[0] not in dependencies
            ]
        for name in local:
            require(all("source" not in p for p in packages if p["name"] == name))
        return lock, [p for p in packages if p["name"] not in local]

    require(normalize(before) == normalize(after))


def classify(base, tip):
    before, after = (read(directory, "Cargo.toml") for directory in (base, tip))
    features_before, features_after = (m.pop("features", {}) for m in (before, after))
    deps_before, deps_after = (m.pop("dependencies", {}) for m in (before, after))
    dependencies = changed(deps_before, deps_after)
    packages = set()
    local = set()
    for alias in dependencies:
        require(alias not in deps_before or alias not in deps_after)
        sources = [deps[alias] for deps in (deps_before, deps_after) if alias in deps]
        for source in sources:
            require(isinstance(source, dict) and source.get("optional") is True)
            require(set(source) <= {"optional", "package", "version", "path", "features", "default-features"})
            name = source.get("package", alias)
            packages.add(name)
            if "path" in source:
                local.add(name)
            # A shared alias or package in another dependency table can
            # affect a configuration via feature unification.
            for manifest, deps in ((before, deps_before), (after, deps_after)):
                tables = [deps, *(manifest.get(kind, {}) for kind in ("dev-dependencies", "build-dependencies"))]
                require("target" not in manifest and "workspace" not in manifest)
                for table in tables:
                    require(not any(
                        key != alias or table is not deps
                        for key, spec in table.items()
                        if key == alias or (spec.get("package", key) if isinstance(spec, dict) else key) == name
                    ))

    for manifest in (before, after):
        package = manifest["package"]
        # Documentation-only include changes are verified by cargo package.
        if "include" in package:
            package["include"] = [path for path in package["include"] if not re.fullmatch(r"/docs/[\w-]+\.md", path)]
    require(before == after)
    impact = feature_impact(features_before, features_after, dependencies)
    for dependency in dependencies:
        require(any(
            entry == f"dep:{dependency}"
            for features in (features_before, features_after)
            for entries in features.values()
            for entry in entries
        ))
    lock_impact(read(base, "Cargo.lock"), read(tip, "Cargo.lock"), before["package"]["name"], packages, local)

    old_lib, new_lib = ((directory / "src/lib.rs").read_bytes() for directory in (base, tip))
    testing_module = b'#[cfg(feature = "testing")]\npub mod testing;\n'
    if old_lib != new_lib:
        require(old_lib.replace(testing_module, b"", 1) == new_lib.replace(testing_module, b"", 1))
        impact.add("testing")
    return sorted(impact)


if __name__ == "__main__":
    try:
        print(" ".join(classify(*(Path(arg) for arg in sys.argv[1:]))))
    except (OSError, ValueError, TypeError, KeyError):
        sys.exit(1)
