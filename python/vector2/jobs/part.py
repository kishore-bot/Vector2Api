"""What the jobs feature tells the core: the jobs that units declare, bound when
the app starts, with the listeners of events and the aliases that call them."""

from typing import TYPE_CHECKING, Any

from vector2.core.errors import StartupError
from vector2.core.parts import Part, register

if TYPE_CHECKING:
    from vector2.core.graph import Graph


class JobsPart(Part):
    turn = 20

    def declare(self, graph: Graph) -> None:
        from vector2.data.db import Db
        from vector2.jobs.api import jobs_of

        count = 0
        for cls, node in graph.units.items():
            for name, _method, _mark in jobs_of(cls):
                place = f"{node.name}.{name}"
                graph.jobs_db = graph.find(Db, place, "app")
                count += 1
                if count > 256:
                    raise StartupError("An app can declare up to 256 jobs. Split large queues into apps.")

    def start(self, graph: Graph) -> None:
        from vector2.jobs.api import BoundJob, Job, jobs_of

        def queue() -> Any:
            return _queue(graph)

        for cls, node in graph.units.items():
            for name, method, mark in jobs_of(cls):
                place = f"{node.name}.{name}"
                if place in graph.jobs:
                    raise StartupError(f"More than one job is named {place}. Give the units distinct names.")
                unit = graph.values[node]
                job = BoundJob(place, method, mark, unit, queue)
                try:
                    setattr(unit, name, Job(job.enqueue))
                except AttributeError:
                    raise StartupError(f"{place}: the unit needs writable attributes to bind its jobs.") from None
                graph.jobs[place] = job
        if graph.events is not None:
            listeners = graph.events.bind(queue, {cls: graph.values[node] for cls, node in graph.units.items()})
            if listeners.keys() & graph.jobs.keys():
                raise StartupError("Job and listener names overlap. Give them distinct names.")
            graph.jobs.update(listeners)
            if len(graph.jobs) > 256:
                raise StartupError("An app can declare up to 256 jobs and listeners. Split large queues into apps.")
        for item in graph.jobs.values():
            for alias in item.aliases:
                if alias in graph.jobs or alias in graph.job_aliases:
                    raise StartupError(f"Job alias {alias} overlaps another job, listener or alias.")
                graph.job_aliases[alias] = item
        if len(graph.job_aliases) > 256:
            raise StartupError("Declare up to 256 job and listener aliases per app.")


def _queue(graph: Graph) -> tuple[Any, float]:
    if not graph.started or graph.jobs_db not in graph.values:
        raise StartupError("Start the app before calling later().")
    return graph.values[graph.jobs_db], graph.job_offset


register(JobsPart())
