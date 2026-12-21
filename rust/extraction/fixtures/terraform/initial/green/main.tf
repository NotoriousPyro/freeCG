variable "cidr" {
  type = string
}
resource "aws_vpc" "network" {
  cidr_block = var.cidr
}
output "id" {
  value = aws_vpc.network.id
}
