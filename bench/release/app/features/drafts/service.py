from vector2 import service

from features.drafts.dto import DraftPage, NewDraft
from features.drafts.model import Draft
from features.drafts.repo import DraftRepo


@service
class DraftService:
    repo: DraftRepo

    async def add(self, new: NewDraft) -> Draft:
        return await self.repo.add(new)

    async def page(self, size: int, cursor: str | None) -> DraftPage:
        return await self.repo.page(size, cursor)
