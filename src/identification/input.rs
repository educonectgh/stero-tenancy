use super::{Failure, Hint};
use Failure::Rejected;
use laravel::http::Request;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Central,
    Tenant,
    Universal,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Host {
    Entry,
    Domain,
    Subdomain,
    Either,
}

/// Trusted static route declaration. Every enabled input is required on the
/// tenant branch. Only one path parameter, at a whole segment, is allowed.
#[derive(Clone)]
pub struct Route {
    pub name: Option<&'static str>,
    pub pattern: &'static str,
    pub mode: Mode,
    pub host: Host,
    pub strip: bool,
    pub header: bool,
    pub query: bool,
    pub origin: bool,
    pub external: bool,
    pub column: &'static str,
    pub relations: &'static [&'static str],
}
impl Route {
    pub fn named(mut self, name: &'static str) -> Self {
        self.name = Some(name);
        self
    }

    pub fn new(pattern: &'static str, mode: Mode, host: Host) -> Self {
        Self {
            name: None,
            pattern,
            mode,
            host,
            strip: false,
            header: false,
            query: false,
            origin: false,
            external: false,
            column: "id",
            relations: &[],
        }
    }
}

#[derive(Clone)]
pub struct Config {
    pub central: Vec<String>,
    pub entries: Vec<String>,
    pub suffixes: Vec<String>,
    pub origins: Vec<String>,
    pub header: String,
    pub query: String,
    pub external_header: String,
    pub allowed_columns: Vec<String>,
    pub allowed_relations: Vec<String>,
    pub timeout: Duration,
    pub routes: Vec<Route>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            central: vec![],
            entries: vec![],
            suffixes: vec![],
            origins: vec![],
            header: "x-tenant".into(),
            query: "tenant".into(),
            external_header: "x-account".into(),
            allowed_columns: vec!["id".into()],
            allowed_relations: vec![],
            timeout: Duration::from_secs(2),
            routes: vec![],
        }
    }
}

pub(super) struct Selection<'a> {
    pub central: bool,
    pub hints: Vec<Hint>,
    pub route: &'a Route,
    pub rewrite: Option<String>,
}

fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}
fn identifier(s: &str) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && s.len() <= 64
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
fn dns(s: &str) -> bool {
    s.len() <= 253
        && s.contains('.')
        && s.rsplit('.')
            .next()
            .is_some_and(|s| s.bytes().any(|b| b.is_ascii_alphabetic()))
        && s.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}
fn segments(path: &str) -> impl Iterator<Item = &str> + Clone {
    path.strip_prefix('/')
        .unwrap_or(path)
        .split('/')
        .filter(move |_| path != "/")
}
fn parameter(part: &str) -> bool {
    part.strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .is_some_and(identifier)
}
fn header<'a>(request: &'a Request, key: &str) -> Result<Option<&'a str>, Failure> {
    let mut values = request.headers().get_all(key).iter();
    let first = values
        .next()
        .map(|s| s.to_str().map_err(|_| Rejected))
        .transpose()?;
    if values.next().is_some() {
        return Err(Rejected);
    }
    Ok(first)
}
fn query<'a>(request: &'a Request, key: &str) -> Result<Option<&'a str>, Failure> {
    let mut value = None;
    if let Some(raw) = request.uri().query() {
        for pair in raw.split('&') {
            let (name, raw) = pair.split_once('=').unwrap_or((pair, ""));
            if !identifier(name) || raw.contains(';') {
                return Err(Rejected);
            }
            if name.eq_ignore_ascii_case(key) && (name != key || value.replace(raw).is_some()) {
                return Err(Rejected);
            }
        }
    }
    Ok(value)
}
fn required(value: Option<&str>, enabled: bool) -> Result<Option<&str>, Failure> {
    if enabled != value.is_some() || value.is_some_and(|s| !token(s)) {
        return Err(Rejected);
    }
    Ok(value)
}
fn overlaps(left: &[&str], right: &[&str]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| a == b || parameter(a) || parameter(b))
}
fn destination(route: &Route) -> Vec<&str> {
    segments(route.pattern)
        .filter(|p| !(route.strip && parameter(p)))
        .collect()
}
fn duplicates<T: PartialEq>(list: &[T]) -> bool {
    list.iter()
        .enumerate()
        .any(|(i, item)| list[..i].contains(item))
}
impl Config {
    /// Resolve an application route name to its validated ingress pattern.
    pub fn named_pattern(&self, name: &str) -> Result<&'static str, Failure> {
        self.validate()?;
        self.routes
            .iter()
            .find(|route| route.name == Some(name))
            .map(|route| route.pattern)
            .ok_or(Rejected)
    }

    pub fn validate(&self) -> Result<(), Failure> {
        if self.routes.is_empty()
            || [
                &self.central,
                &self.entries,
                &self.suffixes,
                &self.origins,
                &self.allowed_columns,
                &self.allowed_relations,
            ]
            .iter()
            .any(|list| duplicates(list))
            || self.suffixes.iter().any(|s| {
                self.suffixes
                    .iter()
                    .any(|other| other.strip_suffix(s).is_some_and(|p| p.ends_with('.')))
            })
            || self.timeout.is_zero()
            || self.timeout > Duration::from_secs(30)
            || !identifier(&self.query)
            || self.header == self.external_header
            || [&self.header, &self.external_header].iter().any(|name| {
                !name.starts_with("x-")
                    || name.len() < 3
                    || name.starts_with("x-forwarded-")
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
            || self
                .allowed_columns
                .iter()
                .chain(&self.allowed_relations)
                .any(|s| !identifier(s))
            || self
                .central
                .iter()
                .chain(&self.entries)
                .chain(&self.suffixes)
                .any(|s| !dns(s))
            || self.entries.iter().any(|s| self.central.contains(s))
            || self
                .origins
                .iter()
                .any(|s| !s.strip_prefix("https://").is_some_and(dns))
        {
            return Err(Rejected);
        }
        for (index, r) in self.routes.iter().enumerate() {
            if r.name.is_some_and(|name| {
                name.len() > 128
                    || !name.split('.').all(identifier)
                    || self.routes[..index]
                        .iter()
                        .any(|prior| prior.name == Some(name))
            }) {
                return Err(Rejected);
            }
            let parts: Vec<_> = segments(r.pattern).collect();
            let count = parts.iter().filter(|p| parameter(p)).count();
            if !r.pattern.starts_with('/')
                || count > 1
                || duplicates(r.relations)
                || (r.mode == Mode::Universal && count != 0)
                || (r.mode == Mode::Central && !r.relations.is_empty())
                || parts.iter().any(|p| !token(p) && !parameter(p))
                || (r.strip && count != 1)
                || !self.allowed_columns.iter().any(|s| s == r.column)
                || r.relations
                    .iter()
                    .any(|key| !self.allowed_relations.iter().any(|s| s == key))
                || (r.origin && self.origins.is_empty())
                || (matches!(r.host, Host::Either | Host::Subdomain) && self.suffixes.is_empty())
                || (r.mode != Mode::Tenant && self.central.is_empty())
                || (r.mode == Mode::Central
                    && (r.host != Host::Entry
                        || count != 0
                        || r.header
                        || r.query
                        || r.external
                        || r.origin))
                || (r.mode != Mode::Central
                    && r.host == Host::Entry
                    && (self.entries.is_empty()
                        || !(count == 1 || r.header || r.query || r.origin || r.external)))
            {
                return Err(Rejected);
            }
            for prior in &self.routes[..index] {
                let other: Vec<_> = segments(prior.pattern).collect();
                if overlaps(&other, &parts)
                    || overlaps(&destination(prior), &destination(r))
                    || overlaps(&other, &destination(r))
                    || overlaps(&destination(prior), &parts)
                {
                    return Err(Rejected);
                }
            }
        }
        Ok(())
    }

    pub(super) fn select<'a>(&'a self, request: &Request) -> Result<Selection<'a>, Failure> {
        if forwarded(request.headers()) {
            return Err(Rejected);
        }
        let host = header(request, "host")?
            .ok_or(Rejected)?
            .to_ascii_lowercase();
        if !dns(&host)
            || request
                .uri()
                .authority()
                .is_some_and(|a| !a.as_str().eq_ignore_ascii_case(&host))
        {
            return Err(Rejected);
        }
        let path = request.uri().path();
        if !path.starts_with('/') || path.len() > 2048 {
            return Err(Rejected);
        }
        let parts: Vec<_> = segments(path).collect();
        if parts.iter().any(|p| !token(p)) {
            return Err(Rejected);
        }
        let route = self
            .routes
            .iter()
            .find(|r| {
                let pattern = segments(r.pattern);
                pattern.clone().count() == parts.len()
                    && pattern.zip(&parts).all(|(p, s)| parameter(p) || p == *s)
            })
            .ok_or(Rejected)?;
        let central = self.central.contains(&host);
        if central && route.mode == Mode::Tenant || !central && route.mode == Mode::Central {
            return Err(Rejected);
        }
        let mut hints = Vec::new();
        if !central {
            match route.host {
                Host::Entry if self.entries.contains(&host) => {}
                Host::Entry => return Err(Rejected),
                _ if self.entries.contains(&host) => return Err(Rejected),
                Host::Domain => hints.push(Hint::Domain(host.clone())),
                Host::Subdomain | Host::Either => {
                    let mut suffixes = self
                        .suffixes
                        .iter()
                        .filter_map(|s| host.strip_suffix(s)?.strip_suffix('.'));
                    let label = suffixes.next();
                    if self.suffixes.contains(&host)
                        || suffixes.next().is_some()
                        || label.is_some_and(|s| s.contains('.'))
                    {
                        return Err(Rejected);
                    }
                    match (route.host, label) {
                        (Host::Subdomain, Some(value)) => hints.push(Hint::Subdomain(value.into())),
                        (Host::Either, Some(value)) => {
                            hints.push(Hint::Either(host.clone(), value.into()))
                        }
                        (Host::Either, None) => hints.push(Hint::Domain(host.clone())),
                        _ => return Err(Rejected),
                    }
                }
            }
        }
        let mut rewrite = None;
        if let Some(index) = segments(route.pattern).position(parameter) {
            if central {
                return Err(Rejected);
            }
            hints.push(Hint::Column(route.column, parts[index].to_string()));
            if route.strip {
                let mut remaining = parts;
                remaining.remove(index);
                rewrite = Some(format!("/{}", remaining.join("/")));
            }
        }
        for value in [
            required(header(request, &self.header)?, route.header && !central)?,
            required(query(request, &self.query)?, route.query && !central)?,
        ]
        .into_iter()
        .flatten()
        {
            hints.push(Hint::Column(route.column, value.to_string()));
        }
        if let Some(value) = required(
            header(request, &self.external_header)?,
            route.external && !central,
        )? {
            hints.push(Hint::External(value.to_string()));
        }
        match (header(request, "origin")?, route.origin && !central) {
            (None, false) => {}
            (Some(origin), true) if self.origins.iter().any(|s| s == origin) => {
                hints.push(Hint::Domain(origin[8..].to_owned()))
            }
            _ => return Err(Rejected),
        }
        if central != hints.is_empty() {
            return Err(Rejected);
        }
        Ok(Selection {
            central,
            hints,
            route,
            rewrite,
        })
    }
}

pub(super) fn forwarded(headers: &laravel::axum::http::HeaderMap) -> bool {
    headers.keys().any(|k| {
        matches!(
            k.as_str(),
            "forwarded" | "x-original-host" | "x-original-url" | "x-rewrite-url"
        ) || k.as_str().starts_with("x-forwarded-")
    })
}
