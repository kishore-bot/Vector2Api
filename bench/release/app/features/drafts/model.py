from datetime import datetime

from vector2.db import Model, key, now


class Draft(Model, tenant=True):
    id: int = key()
    tenant_id: str
    title: str
    text: str
    created: datetime = now()
