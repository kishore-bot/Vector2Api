"""A person's data: what to export and what to erase, said on the models.

    class Order(Model, tenant=True):
        id: int = key()
        owner: Annotated[str, PersonalKey(erase="blank")]
        address: Annotated[str, Personal()]

    data: UserData
    report = await self.data.erase(user_id)
"""

from vector2.userdata import part as _part  # noqa: F401, registers the userdata part with the core
from vector2.userdata.marks import Personal, PersonalKey
from vector2.userdata.service import ErasedReport, TableCount, UserData, UserDataCan

__all__ = ["ErasedReport", "Personal", "PersonalKey", "TableCount", "UserData", "UserDataCan"]
