package main

import (
	"net/http"

	"example.com/app/handlers"
	"example.com/app/store"
	"github.com/gin-gonic/gin"
)

type server struct{ mux *http.ServeMux }

func (s *server) routes() {
	s.mux.HandleFunc("GET /things/{id}", s.show)
	s.mux.HandleFunc("/plain", plain)
	s.mux.Handle("/missing", http.NotFoundHandler())
	s.mux.HandleFunc("/none", http.NotFound)
}

func (s *server) show(w http.ResponseWriter, r *http.Request) {}

func plain(w http.ResponseWriter, r *http.Request) {}

func main() {
	r := gin.Default()
	users := handlers.NewUserHandler()
	v1 := r.Group("/v1")
	v1.GET("/users", users.List)
	v1.POST("/users", auth, users.Create)
	v1.GET("/items", handlers.ListItems)
	v1.DELETE("/inline", func(c *gin.Context) {})
	// v1.GET("/old", plain)
	cache := store.New()
	cache.Put("key", plain)
	cache.Get("/users", &users)
}

func auth(c *gin.Context) {}
