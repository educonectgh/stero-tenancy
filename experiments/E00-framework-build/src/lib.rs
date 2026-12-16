//! Disposable compile-and-link smoke test for the published Laravel Rust crate.
//! This does not boot a server, use a database, or implement tenancy.

#[cfg(test)]
mod tests {
    #[test]
    fn public_application_builder_and_database_facade_are_available() {
        let _builder = laravel::Application::configure();
        // Compile-time type reachability only: no database connection is opened.
        let _connection: Option<laravel::db::Connection> = None;
    }
}
