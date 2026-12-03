data "aws_caller_identity" "current" {}

data "aws_region" "current" {}

locals {
  api_log_stream_arn         = "arn:aws:logs:${data.aws_region.current.region}:${data.aws_caller_identity.current.account_id}:log-group:${var.api_log_group_name}:*"
  worker_log_stream_arn      = "arn:aws:logs:${data.aws_region.current.region}:${data.aws_caller_identity.current.account_id}:log-group:${var.worker_log_group_name}:*"
  tailscale_param_trimmed    = trimspace(var.tailscale_auth_key_ssm_param)
  bridge_tailscale_param_arn = local.tailscale_param_trimmed != "" ? "arn:aws:ssm:${data.aws_region.current.region}:${data.aws_caller_identity.current.account_id}:parameter/${trimprefix(local.tailscale_param_trimmed, "/")}" : ""
}

data "aws_iam_policy_document" "ecs_tasks_assume" {
  statement {
    effect  = "Allow"
    actions = ["sts:AssumeRole"]

    principals {
      type        = "Service"
      identifiers = ["ecs-tasks.amazonaws.com"]
    }

    condition {
      test     = "StringEquals"
      variable = "aws:SourceAccount"
      values   = [data.aws_caller_identity.current.account_id]
    }
  }
}

data "aws_iam_policy_document" "ec2_assume" {
  statement {
    effect  = "Allow"
    actions = ["sts:AssumeRole"]

    principals {
      type        = "Service"
      identifiers = ["ec2.amazonaws.com"]
    }
  }
}

# --- 1. ECS Execution Role for gpuq-api ---

resource "aws_iam_role" "api_execution" {
  name               = "${var.name_prefix}-api-exec-role"
  assume_role_policy = data.aws_iam_policy_document.ecs_tasks_assume.json
}

data "aws_iam_policy_document" "api_execution" {
  statement {
    sid       = "EcrAuthToken"
    effect    = "Allow"
    actions   = ["ecr:GetAuthorizationToken"]
    resources = ["*"] # AWS requires '*' for ecr:GetAuthorizationToken
  }

  statement {
    sid    = "EcrPullApiImage"
    effect = "Allow"
    actions = [
      "ecr:BatchCheckLayerAvailability",
      "ecr:GetDownloadUrlForLayer",
      "ecr:BatchGetImage",
    ]
    resources = [var.api_ecr_repo_arn]
  }

  statement {
    sid    = "CloudWatchLogsApi"
    effect = "Allow"
    actions = [
      "logs:CreateLogStream",
      "logs:PutLogEvents",
    ]
    resources = [local.api_log_stream_arn]
  }

  statement {
    sid     = "ReadApiSecrets"
    effect  = "Allow"
    actions = ["secretsmanager:GetSecretValue"]
    resources = [
      var.api_token_secret_arn,
      var.redis_url_secret_arn,
    ]
  }
}

resource "aws_iam_role_policy" "api_execution" {
  name   = "${var.name_prefix}-api-exec-policy"
  role   = aws_iam_role.api_execution.id
  policy = data.aws_iam_policy_document.api_execution.json
}

# --- 2. Runtime Task Role for gpuq-api ---

resource "aws_iam_role" "api_task" {
  name               = "${var.name_prefix}-api-task-role"
  assume_role_policy = data.aws_iam_policy_document.ecs_tasks_assume.json
}

data "aws_iam_policy_document" "api_task" {
  statement {
    sid       = "ListJobPrefixes"
    effect    = "Allow"
    actions   = ["s3:ListBucket"]
    resources = [var.data_bucket_arn]

    condition {
      test     = "StringLike"
      variable = "s3:prefix"
      values   = ["inputs/*", "outputs/*"]
    }
  }

  statement {
    sid    = "WriteInputs"
    effect = "Allow"
    actions = [
      "s3:PutObject",
      "s3:AbortMultipartUpload",
      "s3:ListMultipartUploadParts",
    ]
    resources = ["${var.data_bucket_arn}/inputs/*"]
  }

  statement {
    sid    = "ReadAndDeleteJobObjects"
    effect = "Allow"
    actions = [
      "s3:GetObject",
      "s3:DeleteObject",
    ]
    resources = [
      "${var.data_bucket_arn}/inputs/*",
      "${var.data_bucket_arn}/outputs/*",
    ]
  }
}

resource "aws_iam_role_policy" "api_task" {
  name   = "${var.name_prefix}-api-task-s3"
  role   = aws_iam_role.api_task.id
  policy = data.aws_iam_policy_document.api_task.json
}

# --- 3. Least-privilege S3 policy shared by RTX 4070 Ti & optional ECS GPU Worker ---

data "aws_iam_policy_document" "worker_s3" {
  statement {
    sid       = "ReadInputs"
    effect    = "Allow"
    actions   = ["s3:GetObject"]
    resources = ["${var.data_bucket_arn}/inputs/*"]
  }

  statement {
    sid    = "WriteOutputs"
    effect = "Allow"
    actions = [
      "s3:PutObject",
      "s3:AbortMultipartUpload",
      "s3:ListMultipartUploadParts",
    ]
    resources = ["${var.data_bucket_arn}/outputs/*"]
  }
}

resource "aws_iam_user" "local_worker" {
  count = var.create_local_worker_iam_user ? 1 : 0

  name = "${var.name_prefix}-rtx4070ti-worker"
  path = "/gpuq/"
}

resource "aws_iam_user_policy" "local_worker" {
  count = var.create_local_worker_iam_user ? 1 : 0

  name   = "${var.name_prefix}-rtx4070ti-s3"
  user   = aws_iam_user.local_worker[0].name
  policy = data.aws_iam_policy_document.worker_s3.json
}

resource "aws_iam_access_key" "local_worker" {
  count = var.create_local_worker_iam_user && var.create_local_worker_access_key ? 1 : 0

  user = aws_iam_user.local_worker[0].name
}

# --- 4. Private Bridge Instance Profile (SSM + optional scoped Tailscale SSM param) ---

resource "aws_iam_role" "bridge" {
  name               = "${var.name_prefix}-bridge-role"
  assume_role_policy = data.aws_iam_policy_document.ec2_assume.json
}

resource "aws_iam_role_policy_attachment" "bridge_ssm" {
  role       = aws_iam_role.bridge.name
  policy_arn = "arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore"
}

data "aws_iam_policy_document" "bridge_tailscale_ssm" {
  count = var.bridge_mode == "tailscale" && local.bridge_tailscale_param_arn != "" ? 1 : 0

  statement {
    sid       = "ReadTailscaleAuthKeyParam"
    effect    = "Allow"
    actions   = ["ssm:GetParameter"]
    resources = [local.bridge_tailscale_param_arn]
  }
}

resource "aws_iam_role_policy" "bridge_tailscale_ssm" {
  count = var.bridge_mode == "tailscale" && local.bridge_tailscale_param_arn != "" ? 1 : 0

  name   = "${var.name_prefix}-bridge-tailscale-ssm"
  role   = aws_iam_role.bridge.id
  policy = data.aws_iam_policy_document.bridge_tailscale_ssm[0].json
}

resource "aws_iam_instance_profile" "bridge" {
  name = "${var.name_prefix}-bridge-profile"
  role = aws_iam_role.bridge.name
}

# --- 5. Optional AWS ECS GPU Worker Roles (when enable_aws_gpu_worker = true) ---

resource "aws_iam_role" "worker_execution" {
  count = var.enable_aws_gpu_worker ? 1 : 0

  name               = "${var.name_prefix}-worker-exec-role"
  assume_role_policy = data.aws_iam_policy_document.ecs_tasks_assume.json
}

data "aws_iam_policy_document" "worker_execution" {
  count = var.enable_aws_gpu_worker ? 1 : 0

  statement {
    sid       = "EcrAuthToken"
    effect    = "Allow"
    actions   = ["ecr:GetAuthorizationToken"]
    resources = ["*"]
  }

  statement {
    sid    = "EcrPullWorkerImage"
    effect = "Allow"
    actions = [
      "ecr:BatchCheckLayerAvailability",
      "ecr:GetDownloadUrlForLayer",
      "ecr:BatchGetImage",
    ]
    resources = [var.worker_ecr_repo_arn]
  }

  statement {
    sid    = "CloudWatchLogsWorker"
    effect = "Allow"
    actions = [
      "logs:CreateLogStream",
      "logs:PutLogEvents",
    ]
    resources = [local.worker_log_stream_arn]
  }

  statement {
    sid       = "ReadRedisUrlOnly"
    effect    = "Allow"
    actions   = ["secretsmanager:GetSecretValue"]
    resources = [var.redis_url_secret_arn]
  }
}

resource "aws_iam_role_policy" "worker_execution" {
  count = var.enable_aws_gpu_worker ? 1 : 0

  name   = "${var.name_prefix}-worker-exec-policy"
  role   = aws_iam_role.worker_execution[0].id
  policy = data.aws_iam_policy_document.worker_execution[0].json
}

resource "aws_iam_role" "worker_task" {
  count = var.enable_aws_gpu_worker ? 1 : 0

  name               = "${var.name_prefix}-worker-task-role"
  assume_role_policy = data.aws_iam_policy_document.ecs_tasks_assume.json
}

resource "aws_iam_role_policy" "worker_task" {
  count = var.enable_aws_gpu_worker ? 1 : 0

  name   = "${var.name_prefix}-worker-task-s3"
  role   = aws_iam_role.worker_task[0].id
  policy = data.aws_iam_policy_document.worker_s3.json
}

resource "aws_iam_role" "ecs_gpu_instance" {
  count = var.enable_aws_gpu_worker ? 1 : 0

  name               = "${var.name_prefix}-ecs-gpu-ec2-role"
  assume_role_policy = data.aws_iam_policy_document.ec2_assume.json
}

resource "aws_iam_role_policy_attachment" "ecs_gpu_ec2" {
  count = var.enable_aws_gpu_worker ? 1 : 0

  role       = aws_iam_role.ecs_gpu_instance[0].name
  policy_arn = "arn:aws:iam::aws:policy/service-role/AmazonEC2ContainerServiceforEC2Role"
}

resource "aws_iam_role_policy_attachment" "ecs_gpu_ssm" {
  count = var.enable_aws_gpu_worker ? 1 : 0

  role       = aws_iam_role.ecs_gpu_instance[0].name
  policy_arn = "arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore"
}

resource "aws_iam_instance_profile" "ecs_gpu_instance" {
  count = var.enable_aws_gpu_worker ? 1 : 0

  name = "${var.name_prefix}-ecs-gpu-profile"
  role = aws_iam_role.ecs_gpu_instance[0].name
}
