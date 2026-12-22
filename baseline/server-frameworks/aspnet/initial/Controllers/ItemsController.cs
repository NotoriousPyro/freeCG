using Microsoft.AspNetCore.Mvc;

namespace Shop.Controllers;

public class ItemsController : Controller
{
    [HttpGet("/items")]
    public IActionResult List() { return View(); }
}
