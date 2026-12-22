"""The P57 container app: one public query, CORS. Keys and certificates come in at run time."""
from vector2 import App, query, unit


@unit(path="/")
class Report:
    @query(public=True)
    async def report(self, word: str) -> str:
        return word * 2000


app = App(Report, config="vector.toml")
