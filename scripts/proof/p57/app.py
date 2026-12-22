"""The P57 proof app: CORS, compression and /metrics from vector.toml; one public query."""
import pathlib

from vector2 import App, query, unit

WORK = pathlib.Path(__file__).resolve().parent


@unit(path="/")
class Report:
    @query(public=True)
    async def report(self, word: str) -> str:
        return word * 2000


app = App(Report, config=WORK / "vector.toml")
