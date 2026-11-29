# ADR 0001: GPU worker pulls jobs from Redis Streams

Status: accepted

The GPU lives on a PC outside the cluster that may be off. The worker connects out to Redis
(consumer group `gpu-workers`) rather than the cluster pushing to it.

Consequences: no inbound ports on the PC; jobs wait while it is offline; crashed jobs are
re-claimed with XAUTOCLAIM; more GPU hosts can join the same group. Redis becomes the sensitive
surface: password + LAN-only exposure are mandatory.
