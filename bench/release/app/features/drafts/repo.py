from vector2 import repo
from vector2.db import add, db, desc, page

from features.drafts.dto import DraftPage, NewDraft
from features.drafts.model import Draft


@repo
class DraftRepo:
    @db("local")
    def add(self, new: NewDraft) -> Draft:
        return add(Draft(title=new.title, text=new.text))

    @db("local")
    def page(self, size: int, cursor: str | None) -> DraftPage:
        return page(Draft, into=DraftPage, order=desc(Draft.id), size=size, cursor=cursor)
