terraform {
  backend "s3" {
    key          = "env/prod/terraform.tfstate"
    encrypt      = true
    use_lockfile = true
  }
}
