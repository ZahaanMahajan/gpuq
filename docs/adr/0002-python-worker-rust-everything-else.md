# ADR 0002: Python for the worker, Rust for API and TUI

Status: accepted

The ML ecosystem (PyTorch, diffusers, faster-whisper) is Python-first. The worker is a thin
queue loop plus handlers; the rest is Rust. The only coupling is the job contract in
`contracts/job.example.json`, verified by tests in both languages.
