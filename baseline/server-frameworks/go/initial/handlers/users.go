package handlers

type UserHandler struct{}

func NewUserHandler() *UserHandler { return &UserHandler{} }

func (h *UserHandler) List() {}

func (h *UserHandler) Create() {}

func NotFound() {}
