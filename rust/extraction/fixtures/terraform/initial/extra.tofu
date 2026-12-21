locals {
  label = "dev"
  tags  = { env = local.label }
}
output "tags" {
  value = local.tags
}
