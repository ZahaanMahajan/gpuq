import json
from pathlib import Path

from gpuq_worker import contract as c

EXAMPLE = Path(__file__).parents[2] / "contracts" / "job.example.json"


def test_example_matches_python_contract():
    job = json.loads(EXAMPLE.read_text())
    assert job["type"] in c.JOB_TYPES
    assert job["status"] in c.STATUSES
    assert c.stream(job["type"]) == "jobs:transcribe"
    assert c.job_key(job["id"]) == f"job:{job['id']}"
