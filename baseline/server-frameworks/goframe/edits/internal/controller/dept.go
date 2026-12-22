package controller

import (
	"context"

	"example.com/app/api/system"
)

type sysDeptController struct{}

func (c *sysDeptController) Orphan(ctx context.Context, req *system.OrphanReq) (err error) {
	return
}
