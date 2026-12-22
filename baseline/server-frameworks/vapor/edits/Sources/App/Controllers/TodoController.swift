import Vapor

struct TodoController: RouteCollection {
    func boot(routes: RoutesBuilder) throws {
        routes.get("todos", use: index)
    }

    func index(req: Request) -> String { return "" }
}
