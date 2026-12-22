package com.shop.order;

import org.springframework.beans.factory.annotation.Value;
import org.springframework.web.bind.annotation.*;

@RestController
@RequestMapping("/api/orders")
public class OrderController {
    private final OrderService service;

    @Value("${shop.page-size:20}")
    private int pageSize;

    public OrderController(OrderService service) { this.service = service; }

    @GetMapping
    public String list() { return service.all(); }

    @GetMapping("/{id}")
    public String show(@PathVariable String id) { return service.find(id); }

    // @DeleteMapping("/{id}") public void drop() {}

    @PostMapping(value = "/import", consumes = "text/csv")
    @ResponseBody
    public String load(@RequestBody String body) { return body; }

    @RequestMapping(value = "/search", method = RequestMethod.GET)
    public String search(String q) { return q; }

    @RequestMapping("/any")
    public String any() { return ""; }

    @PutMapping("/hidden")
    String hidden() { return ""; }

    @PatchMapping("/shown")
    public String shown() { return ""; }
}
