"""Reproducible SOSP evaluation harness and paper-ready report generators."""

from .competitor_runner import (
    CompetitorAdapter,
    DockerCriuAdapter,
    DryRunMockAdapter,
    FirecrackerColdAdapter,
    HttpSandboxAdapter,
    WorkloadSpec,
    build_adapter,
    run_benchmark,
)
from .report import (
    BenchmarkRow,
    load_benchmark_rows,
    parse_result_payload,
    percentile_nearest_rank,
    render_csv,
    render_latex,
    render_markdown,
)

__all__ = [
    "BenchmarkRow",
    "CompetitorAdapter",
    "DockerCriuAdapter",
    "DryRunMockAdapter",
    "FirecrackerColdAdapter",
    "HttpSandboxAdapter",
    "WorkloadSpec",
    "build_adapter",
    "load_benchmark_rows",
    "parse_result_payload",
    "percentile_nearest_rank",
    "render_csv",
    "render_latex",
    "render_markdown",
    "run_benchmark",
]
