use laravel::prelude::*;

/// Keep these paths in the provider's authorized route plan.
pub fn routes(route: &mut Router) {
    route.get("/", || async { "Welcome to your tenant" });
}
