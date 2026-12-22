package main

import (
	"example.com/app/handlers"
	"github.com/gin-gonic/gin"
)

func main() {
	items := &handlers.ItemHandler{}
	r := gin.Default()
	r.PATCH("/items", items.List)
}
