"""A help desk with one @rag route and one @cag route.

The model and the embeddings come from `[ai]` in vector.toml, and the key from the vault:

    [ai]
    provider = "anthropic"
    model = "claude-haiku-5-5"
    embedding_provider = "openai"
    embedding_model = "text-embedding-3-small"
    embedding_dimensions = 1536
    sources = ["manuals", "company-rules"]

    vector secrets set ai.api_key --flavor dev
"""

from vector2 import unit
from vector2.ai.knowledge import Answer, cag, rag


@unit
class Help:
    @rag("manuals", instruct="Answer briefly, only from the manuals.", top_k=5, allow="help:ask")
    async def ask(self, question: str) -> Answer:
        """Answers a question about our products."""

    @cag("company-rules", instruct="Explain the company rules.", allow="help:ask")
    async def rules(self, question: str) -> Answer:
        """Explains the company rules."""
