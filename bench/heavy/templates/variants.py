"""The fifth route of a plain feature (stats, find or export) and the job and event."""

STATS = {
    "dto_variant": '''

@dataclass
class BucketStats:
    bucket: str
    rows: int
    amount: int
''',
    "model_variant": '''

@dataclass
class Buckets:
    """One line for each bucket: what `stats` groups."""

    bucket: str
    rows: Annotated[int, CountRows()]
    amount: Annotated[int, Sum(Row.amount)]
''',
    "repo_variant": '''
    @cached(seconds=$seconds)
    @db
    def stats(self) -> list[Buckets]:
        return group(Buckets, of=Row, order=desc("rows"), limit=20)
''',
    "service_variant": '''
    async def stats(self) -> list[BucketStats]:
        return [BucketStats(one.bucket, one.rows, one.amount) for one in await self.repo.stats()]
''',
    "unit_variant": '''
    @query(path="/stats", allow=Perm.${CODE}_READ)
    async def stats(self) -> list[BucketStats]:
        return await self.service.stats()
''',
}

FIND = {
    "dto_variant": '''

@dataclass
class RowFilter:
    floor: Amount = 0
    size: Annotated[int, Range(min=1, max=100)] = 20
    bucket: Text | None = None


@dataclass
class RowFound:
    trace: str
    items: list[RowOut]
''',
    "repo_variant": '''
    @db
    def search(self, floor: int, size: int, bucket: str | None) -> list[RowOut]:
        return find(Row, into=RowOut, where=[Row.amount >= floor, optional(Row.bucket == bucket)],
                    order=Row.id, limit=size)
''',
    "service_variant": '''
    async def search(self, trace: str, wanted: RowFilter) -> RowFound:
        return RowFound(trace, await self.repo.search(wanted.floor, wanted.size, wanted.bucket))
''',
    "unit_variant": '''
    @query(path="/find", allow=Perm.${CODE}_READ)
    async def search(
        self, wanted: Annotated[RowFilter, Query()], trace: Annotated[str, Header("X-Trace")],
    ) -> RowFound:
        return await self.service.search(trace, wanted)
''',
}

EXPORT = {
    "dto_variant": "",
    "repo_variant": "",
    "service_variant": "",
    "unit_variant": '''
    @stream(path="/export", allow=Perm.${CODE}_READ)
    async def export(self, rows: Size = 20) -> AsyncIterator[RowOut]:
        for row in (await self.service.page(rows, None)).items:
            yield row
''',
}

# A job stored in the transaction of `add`; it marks the row when it has run.
JOB = {
    "repo_job": '''
    @db
    def job_ran(self, id: int) -> None:
        change(Row, where=[Row.id == id], job_done=True)
''',
    "service_job": '''
    @job(retries=20, deadline="1m", concurrency=4)
    async def settle(self, id: int) -> None:
        await self.repo.job_ran(id)
''',
    "after_add": "        await self.settle.later(row.id)\n",
    "work_import": "from vector2.jobs import job\n",
}

# A stored event of `add`; its listener marks the row.
EVENT = {
    "event_class": '''

@event(durable=True, key="id")
@dataclass
class ${Name}Added:
    id: int
''',
    "send": "    added: Send[${Name}Added]\n",
    "repo_event": '''
    @db
    def event_ran(self, id: int) -> None:
        change(Row, where=[Row.id == id], event_done=True)
''',
    "service_event": '''
    @listen(retries=20, deadline="1m", concurrency=4)
    async def noted(self, happened: ${Name}Added) -> None:
        await self.repo.event_ran(happened.id)
''',
    "after_add": "        await self.added(${Name}Added(row.id))\n",
    "work_import": "from vector2.events import listen\n",
}
