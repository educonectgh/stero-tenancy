//! Strict, redacted normalization of Laravel 0.7.0 central connection sources.
//! Its internal driver URL parser is private: accept a reviewed subset and
//! reject unknown/duplicate parameters instead of guessing routing semantics.
use super::{DatabaseAdapter, central::InstallError};
#[cfg(feature = "sqlite")]
use laravel::config::database::SqliteOptions;
#[cfg(any(feature = "postgres", feature = "mysql"))]
use laravel::config::database::SslMode;
use laravel::{
    Result,
    config::database::{ConnectionConfig, Source},
};
#[cfg(feature = "sqlite")]
use std::collections::HashSet;
use std::path::Path;

fn invalid() -> laravel::Error {
    InstallError::Invalid.into()
}

fn decode(value: &str) -> Result<String> {
    let decoded = percent_encoding::percent_decode_str(value)
        .decode_utf8()
        .map_err(|_| invalid())?;
    if decoded.is_empty() || decoded.contains('\0') {
        return Err(invalid());
    }
    Ok(decoded.into_owned())
}

pub(super) fn adapter(connection: &ConnectionConfig) -> Result<DatabaseAdapter> {
    DatabaseAdapter::from_source(&connection.source).ok_or_else(invalid)
}

/// Resolve without opening a pool or granting authority. None requires an
/// absolute SQLite filename (e.g. a named central connection definition).
pub(super) fn normalize(
    connection: &ConnectionConfig,
    base: Option<&Path>,
) -> Result<ConnectionConfig> {
    #[cfg(not(feature = "sqlite"))]
    let _ = base;

    if connection.read.is_some()
        || connection.write.is_some()
        || connection.password_provider.is_some()
        || !connection.init_sql.is_empty()
    {
        return Err(invalid());
    }
    let mut result = connection.clone();
    if let Source::Url(raw) = &connection.source {
        result.source = parse_url(raw)?;
    }
    #[cfg(feature = "sqlite")]
    if let Source::Sqlite(options) = &mut result.source {
        if options.in_memory || options.read_only || options.shared_cache || options.vfs.is_some() {
            return Err(invalid());
        }
        if !options.filename.is_absolute() {
            options.filename = base.ok_or_else(invalid)?.join(&options.filename);
        }
        if !options.filename.is_absolute() {
            return Err(invalid());
        }
        // Existing files only, even if the host normally uses mode=rwc.
        options.create_if_missing = false;
    }
    adapter(&result)?;
    Ok(result)
}

fn parse_url(raw: &str) -> Result<Source> {
    #[cfg(feature = "sqlite")]
    if let Some(rest) = raw.strip_prefix("sqlite:") {
        return sqlite(rest);
    }
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    {
        network(raw)
    }
    #[cfg(not(any(feature = "postgres", feature = "mysql")))]
    Err(invalid())
}

#[cfg(feature = "sqlite")]
fn sqlite(rest: &str) -> Result<Source> {
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = decode(path.strip_prefix("//").unwrap_or(path))?;
    if path == ":memory:" || path.contains('#') {
        return Err(invalid());
    }
    let mut options = SqliteOptions::new().filename(path);
    let mut seen = HashSet::new();
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if !seen.insert(key.to_string()) {
            return Err(invalid());
        }
        match (key.as_ref(), value.as_ref()) {
            ("mode", "rw" | "rwc")
            | ("cache", "private")
            | ("foreign_keys", "1" | "true" | "on" | "yes") => {}
            ("journal_mode", value) => {
                options.journal_mode = Some(value.parse().map_err(|_| invalid())?)
            }
            ("synchronous", value) => {
                options.synchronous = Some(value.parse().map_err(|_| invalid())?)
            }
            ("busy_timeout", value) => {
                options.busy_timeout =
                    std::time::Duration::from_millis(value.parse().map_err(|_| invalid())?).into()
            }
            ("statement_cache_capacity", value) => {
                options.statement_cache_capacity = value.parse().map_err(|_| invalid())?
            }
            _ => return Err(invalid()),
        }
    }
    Ok(Source::Sqlite(options))
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
fn network(raw: &str) -> Result<Source> {
    let parsed = url::Url::parse(raw).map_err(|_| invalid())?;
    if parsed.fragment().is_some() {
        return Err(invalid());
    }
    let host = decode(
        parsed
            .host_str()
            .ok_or_else(invalid)?
            .trim_start_matches('[')
            .trim_end_matches(']'),
    )?;
    let user = decode(parsed.username())?;
    let password = parsed.password().map(decode).transpose()?;
    let database = decode(parsed.path().trim_start_matches('/'))?;
    if database.contains('/') {
        return Err(invalid());
    }
    let scheme = parsed.scheme();
    let postgres = matches!(scheme, "postgres" | "postgresql");
    let mut params = std::collections::BTreeMap::new();
    for (key, value) in parsed.query_pairs() {
        let key = match key.as_ref() {
            "sslmode" | "ssl-mode" => "sslmode",
            "sslrootcert" => "sslrootcert",
            "ssl-ca" if !postgres => "sslrootcert",
            "sslcert" => "sslcert",
            "ssl-cert" if !postgres => "sslcert",
            "sslkey" => "sslkey",
            "ssl-key" if !postgres => "sslkey",
            "statement_cache_capacity" | "statement-cache-capacity" => "statement_cache_capacity",
            "application_name" if postgres => "application_name",
            "charset" if !postgres => "charset",
            _ => return Err(invalid()),
        };
        if value.contains('\0') || params.insert(key, value.into_owned()).is_some() {
            return Err(invalid());
        }
    }
    let system = postgres
        && params
            .get("sslrootcert")
            .is_some_and(|value| value == "system");
    let tls = params
        .remove("sslmode")
        .map(|value| value.parse::<SslMode>().map_err(|_| invalid()))
        .transpose()?
        .unwrap_or(if system {
            SslMode::VerifyFull
        } else {
            SslMode::Prefer
        });
    if system && tls != SslMode::VerifyFull {
        return Err(invalid());
    }
    let root = params
        .remove("sslrootcert")
        .filter(|_| !system)
        .map(std::path::PathBuf::from);
    let cert = params.remove("sslcert").map(std::path::PathBuf::from);
    let key = params.remove("sslkey").map(std::path::PathBuf::from);
    let capacity = params
        .remove("statement_cache_capacity")
        .map(|v| v.parse::<usize>().map_err(|_| invalid()))
        .transpose()?;
    match scheme {
        #[cfg(feature = "postgres")]
        "postgres" | "postgresql" => {
            let mut options = laravel::config::database::PostgresOptions::new()
                .host(host)
                .port(parsed.port().unwrap_or(5432))
                .username(user)
                .database(database)
                .ssl_mode(tls);
            options.password = password;
            options.ssl_root_cert = root;
            options.ssl_client_cert = cert;
            options.ssl_client_key = key;
            options.application_name = params.remove("application_name");
            if let Some(capacity) = capacity {
                options.statement_cache_capacity = capacity;
            }
            if !params.is_empty() {
                return Err(invalid());
            }
            Ok(Source::Postgres(options))
        }
        #[cfg(feature = "mysql")]
        "mysql" | "mariadb" => {
            let mut options = laravel::config::database::MySqlOptions::new()
                .host(host)
                .port(parsed.port().unwrap_or(3306))
                .username(user)
                .database(database)
                .ssl_mode(tls);
            options.password = password;
            options.ssl_root_cert = root;
            options.ssl_client_cert = cert;
            options.ssl_client_key = key;
            if let Some(charset) = params.remove("charset") {
                options.charset = charset;
            }
            if let Some(capacity) = capacity {
                options.statement_cache_capacity = capacity;
            }
            if !params.is_empty() {
                return Err(invalid());
            }
            Ok(if scheme == "mysql" {
                Source::MySql(options)
            } else {
                Source::MariaDb(options)
            })
        }
        _ => Err(invalid()),
    }
}

pub(super) fn same_target(left: &Source, right: &Source) -> bool {
    match (left, right) {
        #[cfg(feature = "sqlite")]
        (Source::Sqlite(a), Source::Sqlite(b)) => {
            a.filename == b.filename
                || same_file::is_same_file(&a.filename, &b.filename).unwrap_or(false)
        }
        #[cfg(feature = "postgres")]
        (Source::Postgres(a), Source::Postgres(b)) => {
            a.host == b.host && a.port == b.port && a.database == b.database && a.socket == b.socket
        }
        #[cfg(feature = "mysql")]
        (Source::MySql(a), Source::MySql(b)) | (Source::MariaDb(a), Source::MariaDb(b)) => {
            a.host == b.host && a.port == b.port && a.database == b.database && a.socket == b.socket
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "sqlite")]
    #[test]
    fn default_sqlite_url_preserves_target_without_authorizing_creation() {
        let base = Path::new("/synthetic/application");
        let connection = normalize(
            &ConnectionConfig::new(
                "sqlite://storage/central%20registry.sqlite?mode=rwc&cache=private",
            ),
            Some(base),
        )
        .unwrap();
        let Source::Sqlite(options) = connection.source else {
            panic!("incorrect driver")
        };
        assert_eq!(
            options.filename,
            base.join("storage/central registry.sqlite")
        );
        assert!(!options.create_if_missing);
        for url in [
            "sqlite::memory:",
            "sqlite://central.sqlite?mode=ro",
            "sqlite://central.sqlite?mode=rw&mode=rwc",
            "sqlite://central.sqlite?cache=shared",
            "sqlite://central.sqlite?vfs=other",
        ] {
            assert!(normalize(&ConnectionConfig::new(url), Some(base)).is_err());
        }
    }

    #[cfg(not(feature = "sqlite"))]
    #[test]
    fn rejects_sqlite_url_without_sqlite_feature() {
        let connection = ConnectionConfig::new("sqlite:///synthetic/central.sqlite?mode=rw");
        assert!(normalize(&connection, None).is_err());
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn postgres_url_reuses_encoded_credentials_and_verified_tls() {
        let url = "postgres://app:fixture%40password@db.example.test:5433/central?sslrootcert=system&statement_cache_capacity=0";
        let connection = normalize(&ConnectionConfig::new(url), None).unwrap();
        let Source::Postgres(options) = connection.source else {
            panic!("incorrect driver")
        };
        assert_eq!(options.username, "app");
        assert_eq!(options.password.as_deref(), Some("fixture@password"));
        assert_eq!(options.database.as_deref(), Some("central"));
        assert_eq!(options.port, 5433);
        assert_eq!(options.ssl_mode, SslMode::VerifyFull);
        assert_eq!(options.statement_cache_capacity, 0);
        assert!(options.ssl_root_cert.is_none());
        for query in [
            "dbname=tenant",
            "host=other",
            "options=-csearch_path=tenant",
            "sslmode=disable&ssl-mode=verify-full",
            "sslrootcert=system&sslmode=require",
        ] {
            let url = format!("postgres://app:fixture-secret@db.example.test/central?{query}");
            let error = normalize(&ConnectionConfig::new(url), None).unwrap_err();
            assert!(!error.to_string().contains("fixture-secret"));
        }
    }

    #[cfg(feature = "mysql")]
    #[test]
    fn mysql_family_retains_dialect_and_tls_options() {
        for (scheme, expected) in [
            ("mysql", DatabaseAdapter::MySql),
            ("mariadb", DatabaseAdapter::MariaDb),
        ] {
            let url = format!(
                "{scheme}://app:fixture%40password@db.example.test/central?ssl-mode=verify-full&ssl-ca=%2Ffixture%2Fca.pem"
            );
            let connection = normalize(&ConnectionConfig::new(url), None).unwrap();
            assert_eq!(adapter(&connection).unwrap(), expected);
            let (Source::MySql(options) | Source::MariaDb(options)) = connection.source else {
                panic!("incorrect driver")
            };
            assert_eq!(options.password.as_deref(), Some("fixture@password"));
            assert_eq!(options.ssl_mode, SslMode::VerifyFull);
            assert_eq!(
                options.ssl_root_cert.as_deref(),
                Some(Path::new("/fixture/ca.pem"))
            );
        }
    }
}
