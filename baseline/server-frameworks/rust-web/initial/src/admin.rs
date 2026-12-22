use actix_web::{get, web, App};

#[get("/hello/{name}")]
pub async fn hello() {}

pub fn config() {
    App::new()
        .route("/direct", web::get().to(hello))
        .service(web::resource("/things").route(web::post().to(list_users)))
        .service(web::resource("/all").to(hello));
}

pub async fn list_users() {}
