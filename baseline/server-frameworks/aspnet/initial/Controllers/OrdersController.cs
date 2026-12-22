using Microsoft.AspNetCore.Mvc;

namespace Shop.Controllers;

[ApiController]
[Route("api/[controller]")]
public class OrdersController : ControllerBase
{
    [HttpGet]
    public IActionResult List() { return Ok(); }

    [HttpGet("{id}")]
    [Authorize]
    public async Task<IActionResult> Get(int id) { return Ok(); }

    // [HttpDelete] public IActionResult Drop() { return Ok(); }

    [HttpPost("import", Name = "import")]
    IActionResult Import() { return Ok(); }

    [HttpPut("{id}")]
    public IActionResult Replace(int id) { return Ok(); }
}
