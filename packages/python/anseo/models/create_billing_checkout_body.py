from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define

from ..models.create_billing_checkout_body_interval import (
    CreateBillingCheckoutBodyInterval,
)

T = TypeVar("T", bound="CreateBillingCheckoutBody")


@_attrs_define
class CreateBillingCheckoutBody:
    """
    Attributes:
        plan (str): Target plan slug (e.g. 'starter', 'pro', 'agency').
        interval (CreateBillingCheckoutBodyInterval):
        success_url (str):
        cancel_url (str):
    """

    plan: str
    interval: CreateBillingCheckoutBodyInterval
    success_url: str
    cancel_url: str

    def to_dict(self) -> dict[str, Any]:
        plan = self.plan

        interval = self.interval.value

        success_url = self.success_url

        cancel_url = self.cancel_url

        field_dict: dict[str, Any] = {}

        field_dict.update(
            {
                "plan": plan,
                "interval": interval,
                "success_url": success_url,
                "cancel_url": cancel_url,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        plan = d.pop("plan")

        interval = CreateBillingCheckoutBodyInterval(d.pop("interval"))

        success_url = d.pop("success_url")

        cancel_url = d.pop("cancel_url")

        create_billing_checkout_body = cls(
            plan=plan,
            interval=interval,
            success_url=success_url,
            cancel_url=cancel_url,
        )

        return create_billing_checkout_body
