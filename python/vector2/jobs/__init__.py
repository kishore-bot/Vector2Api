"""Durable background jobs on the application's PostgreSQL database."""

from vector2.jobs import part as _part  # noqa: F401, registers the jobs part with the core
from vector2.jobs.api import job, job_id

__all__ = ["job", "job_id"]
