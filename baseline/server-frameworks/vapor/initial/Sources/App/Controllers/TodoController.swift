import Vapor

struct TodoController: RouteCollection {
    func boot(routes: RoutesBuilder) throws {
        let todos = routes.grouped("todos")
        todos.get(use: index)
        todos.delete(":todoID", use: self.remove)
    }

    func index(req: Request) -> String { return "" }

    func remove(req: Request) -> String { return "" }
}
