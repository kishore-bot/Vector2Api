"""The app of the tests of rag."""

from dataclasses import asdict, dataclass

from vector2 import Caller, command, unit
from vector2.rag import Answer, Rag, rag

TOKENS = {"acme": Caller("acme", "u1", ()), "globex": Caller("globex", "u2", ())}


@dataclass
class Upload:
    document: str
    text: str
    version: int
    source: str = "manuals"


@dataclass
class Look:
    question: str


@dataclass
class Found:
    document: str
    text: str
    version: int


@unit
class Library:
    docs: Rag

    @command
    async def upload(self, body: Upload) -> str:
        made = await self.docs.put(body.document, body.text, source=body.source, version=body.version)
        return made.state

    @command
    async def remove(self, body: Upload) -> bool:
        return await self.docs.remove(body.document)

    @command
    async def search(self, body: Look) -> list[Found]:
        found = await self.docs.search(body.question, top_k=20)
        return [Found(one.source.document, one.text, one.source.version) for one in found]

    @command
    async def whole(self, body: Look) -> str:
        return (await self.docs.text("manuals")).quoted_text

    @command(public=True)
    async def anonymous(self, body: Look) -> int:
        return len(await self.docs.search(body.question))

    @rag("manuals", instruct="Answer only from the excerpts.", min_score=-1.0)
    async def ask(self, question: str) -> Answer:
        """Answers from the manuals."""


def config(database: str, base: str, modules: str = "", more: str = "") -> str:
    return (
        f'[server]\nhttp_tcp = true\n{database}\n'
        f'[modules]\nuse = ["db", "postgres", "ai", "rag"{modules}]\n'
        f'[ai]\nprovider = "openai"\nmodel = "fake"\nbase_url = "{base}"\n'
        f'embedding_model = "fake-embed"\nembedding_base_url = "{base}"\n'
        'requests_per_minute = 10000\ntokens = 100000000\nparallel = 64\n'
        '[rag]\nmodel = "fake-embed"\ndimensions = 256\nsources = ["manuals", "rules"]\n'
        f"chunk_bytes = 200\noverlap_bytes = 40\n{more}"
    )
