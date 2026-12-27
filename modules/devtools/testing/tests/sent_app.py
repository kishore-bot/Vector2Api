"""The app of `test_sent.py`: it sends mail, calls another service and puts jobs in."""

from dataclasses import dataclass

from vector2 import App, Caller, command, provider, unit
from vector2.http import Http, Refused
from vector2.jobs import job
from vector2.mail import Attachment, Mailer, Message

RAN: list = []


@dataclass
class Order:
    name: str
    copies: int = 1


@dataclass
class Rate:
    currency: str
    units: int


@provider
class Rates(Http):
    entry = "rates"


@unit(path="/")
class Shop:
    mailer: Mailer
    rates: Rates

    @command(public=True)
    async def greet(self, to: str) -> str:
        return await self.mailer.send(Message(to=[to], subject="Hello", text="Hi"))

    @command(public=True)
    async def own(self, to: str) -> str:
        """A mailer that the code makes itself."""
        note = Attachment("a.txt", b"abc")
        return await Mailer().send(Message(to=[to], subject="Own", text="Hi", attachments=[note]))

    @command(public=True)
    async def latest(self) -> int:
        return (await self.rates.get("/latest", answer=Rate)).units

    @command(public=True)
    async def buy(self, order: Order) -> int:
        try:
            made = await self.rates.request("POST", "/orders", answer=Rate, body=order)
        except Refused as error:
            return error.answered
        return made.units

    @job(retries=1)
    async def pack(self, order: Order) -> None:
        RAN.append(order)
        await Mailer().send(Message(to=["pack@example.com"], subject=order.name, text="packed"))

    @job(retries=1)
    async def broken(self) -> None:
        raise ValueError("no paper")

    @job(retries=0)
    async def first(self) -> None:
        await self.pack.later(Order("second"))

    @command(public=True)
    async def put(self, name: str) -> str:
        return await self.pack.later(Order(name, 2))

    @command(public=True)
    async def put_later(self) -> str:
        return await self.pack.options(after="2d").later(Order("late"))

    @command(public=True)
    async def put_broken(self) -> str:
        return await self.broken.later()

    @command(public=True)
    async def put_chain(self) -> str:
        return await self.first.later()

    @command(public=True)
    async def undone(self) -> str:
        await self.pack.later(Order("rolled back"))
        raise ValueError("no")


def make(**more):
    return App(Shop, provide=[Rates], tokens={"none": Caller("test")}, **more)
