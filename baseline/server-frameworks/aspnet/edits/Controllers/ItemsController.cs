using Microsoft.AspNetCore.Mvc;

namespace Shop.Controllers;

[Route("stock")]
public class ItemsController : Controller
{
    [HttpPatch]
    public IActionResult Change() { return View(); }
}
