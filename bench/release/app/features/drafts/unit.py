from typing import Annotated

from vector2 import Created, Range, command, query, unit

from features.drafts.dto import DraftOut, DraftPage, NewDraft
from features.drafts.service import DraftService


@unit
class Drafts:
    service: DraftService

    @command(path="/", allow="orders:write", success=Created("/drafts/{id}"))
    async def add(self, new: NewDraft) -> DraftOut:
        return await self.service.add(new)

    @query(path="/", allow="orders:read")
    async def page(
        self, size: Annotated[int, Range(min=1, max=100)] = 20, cursor: str | None = None
    ) -> DraftPage:
        return await self.service.page(size, cursor)
