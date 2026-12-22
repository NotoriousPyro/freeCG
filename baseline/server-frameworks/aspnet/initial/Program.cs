using Shop.Endpoints;

var app = WebApplication.Create(args);
app.MapGet("/health", () => "ok");
app.MapGet("/carts", CartEndpoints.List);
app.MapPost("/carts", CartEndpoints.Create);
app.MapDelete("/ping", Ping);
app.Run();

static string Ping() { return "pong"; }
