terraform {
  backend "s3" {
    key          = "env/dev/terraform.tfstate"
    encrypt      = true
    use_lockfile = true
  }
}
