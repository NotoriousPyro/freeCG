variable "network_range" {
  type = string
}
module "network" {
  source = "./green"
  cidr = var.network_range
}
output "selected" {
  value = module.network.id
}
