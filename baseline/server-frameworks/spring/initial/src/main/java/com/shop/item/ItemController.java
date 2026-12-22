package com.shop.item;

import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.RestController;

@RestController
public class ItemController {
    @GetMapping("/items")
    public String list() { return ""; }

    @GetMapping("/items/{id}")
    public String show(String id) { return show(id, false); }

    public String show(String id, boolean full) { return id; }
}
