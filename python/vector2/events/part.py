"""What the events feature tells the core: the event bus of the app, built when the
app starts. Its listeners are jobs, so the jobs part binds them."""

from typing import TYPE_CHECKING

from vector2.core.parts import Part, register

if TYPE_CHECKING:
    from vector2.core.graph import Graph


class EventsPart(Part):
    # After the jobs: listeners use the database of the jobs when there is one.
    turn = 30

    def declare(self, graph: Graph) -> None:
        from vector2.data.db import Db
        from vector2.events.bus import EventBus, RelaySettings

        relay_settings = RelaySettings() if graph.relay is None else graph.config.read("relay", RelaySettings)
        graph.events = EventBus.build(tuple(graph.units), graph.relay, settings=graph.config.events,
                                      relay_settings=relay_settings)
        # Listeners that keep their state in the database need a job database, when no job has one.
        if graph.events is not None and graph.events.needs_db and graph.jobs_db is None:
            graph.jobs_db = graph.find(Db, "durable event listeners", "app")


register(EventsPart())
