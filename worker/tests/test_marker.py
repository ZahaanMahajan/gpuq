from dataclasses import replace

from gpuq_worker.main import mount_ok


def test_no_marker_configured_means_always_ok(cfg):
    assert mount_ok(cfg)


def test_missing_marker_blocks_then_present_allows(cfg, tmp_path):
    guarded = replace(cfg, data_dir=str(tmp_path), data_marker=".gpuq-mounted")
    assert not mount_ok(guarded)
    (tmp_path / ".gpuq-mounted").write_text("")
    assert mount_ok(guarded)
