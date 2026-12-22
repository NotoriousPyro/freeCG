package controller

import (
	"context"

	"example.com/app/api/system"
)

type sysDeptController struct{}

func (c *sysDeptController) List(ctx context.Context, req *system.DeptSearchReq) (res *system.DeptSearchRes, err error) {
	return helper(ctx)
}

func (c *sysDeptController) Add(ctx context.Context, req *system.DeptAddReq) (err error) {
	return
}

func helper(ctx context.Context) (res *system.DeptSearchRes, err error) {
	return
}
