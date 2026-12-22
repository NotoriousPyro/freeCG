mod handlers;
mod admin;

use axum::{routing::get, Router};
use handlers::create_user;

fn main() {
    let app = Router::new()
        .route("/users", get(handlers::list_users).post(create_user))
        .route("/admin", get(admin::list_users))
        .route("/health", get(health));
    // .route("/old", get(health))
}

async fn health() -> &'static str { "ok" }
