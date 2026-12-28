from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast

from attrs import define as _attrs_define

from ..models.create_credit_pack_checkout_body_pack_sku import (
    CreateCreditPackCheckoutBodyPackSku,
)
from ..types import UNSET, Unset

T = TypeVar("T", bound="CreateCreditPackCheckoutBody")


@_attrs_define
class CreateCreditPackCheckoutBody:
    """
    Attributes:
        pack_sku (CreateCreditPackCheckoutBodyPackSku):
        auto_topup (bool | None | Unset):
    """

    pack_sku: CreateCreditPackCheckoutBodyPackSku
    auto_topup: bool | None | Unset = UNSET

    def to_dict(self) -> dict[str, Any]:
        pack_sku = self.pack_sku.value

        auto_topup: bool | None | Unset
        if isinstance(self.auto_topup, Unset):
            auto_topup = UNSET
        else:
            auto_topup = self.auto_topup

        field_dict: dict[str, Any] = {}

        field_dict.update(
            {
                "pack_sku": pack_sku,
            }
        )
        if auto_topup is not UNSET:
            field_dict["auto_topup"] = auto_topup

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        pack_sku = CreateCreditPackCheckoutBodyPackSku(d.pop("pack_sku"))

        def _parse_auto_topup(data: object) -> bool | None | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(bool | None | Unset, data)

        auto_topup = _parse_auto_topup(d.pop("auto_topup", UNSET))

        create_credit_pack_checkout_body = cls(
            pack_sku=pack_sku,
            auto_topup=auto_topup,
        )

        return create_credit_pack_checkout_body
