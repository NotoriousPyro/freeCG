variable "network_range" {
  type = string
}
module "network" {
  source = "./blue"
  cidr = var.network_range
}
output "selected" {
  value = module.network.id
}
