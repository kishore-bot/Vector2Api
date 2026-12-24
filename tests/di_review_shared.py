"""Shared test fields and tests (the Hilt @TestInstallIn idea): a base class that many test classes inherit.

A test class that inherits SharedMailTests gets its fields and its test methods. Nothing is registered anywhere."""

from collections.abc import AsyncIterator
from typing import Protocol

from vector2 import provider, query, unit
from vector2.testing import Fake, TestApp, expect


class Mail(Protocol):
    async def send(self, to: str) -> str: ...


@provider
async def smtp() -> AsyncIterator[Mail]:
    raise RuntimeError("the real mail server must not open in a test")
    yield  # pragma: no cover


@unit
class Orders:
    mail: Mail

    @query(public=True)
    async def receipt(self, product: str) -> str:
        return await self.mail.send(product)


class SharedMailTests:
    api: TestApp
    mail: Fake[Mail]

    async def test_receipt_comes_from_the_shared_fake(self):
        self.mail.answer(Mail.send, "shared")
        expect(await self.api.call("Orders.receipt", {"product": "pen"})).equals("shared")
