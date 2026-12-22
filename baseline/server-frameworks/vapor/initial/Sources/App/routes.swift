import Vapor

func routes(_ app: Application) throws {
    let users = UserController()
    app.get("health", use: health)
    app.get("users", use: users.list)
    app.group("api") { api in
        api.post("users", ":id", use: users.create)
    }
    // app.get("old", use: health)
    let key = Environment.get("KEY")
}

func health(req: Request) -> String { return "ok" }
