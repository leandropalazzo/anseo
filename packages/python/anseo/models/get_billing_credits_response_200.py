from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..types import UNSET, Unset

T = TypeVar("T", bound="GetBillingCreditsResponse200")


@_attrs_define
class GetBillingCreditsResponse200:
    """
    Attributes:
        monthly_remaining_qcr (int):
        topup_remaining_qcr (int):
        total_remaining_qcr (int):
        monthly_remaining_credits (float):
        topup_remaining_credits (float):
        total_remaining_credits (float):
        plan (str):
        byok_enabled (bool):
        monthly_reset_at (datetime.datetime | None | Unset):
        byo_multiplier (int | None | Unset):
        auto_topup_sku (None | str | Unset):
    """

    monthly_remaining_qcr: int
    topup_remaining_qcr: int
    total_remaining_qcr: int
    monthly_remaining_credits: float
    topup_remaining_credits: float
    total_remaining_credits: float
    plan: str
    byok_enabled: bool
    monthly_reset_at: datetime.datetime | None | Unset = UNSET
    byo_multiplier: int | None | Unset = UNSET
    auto_topup_sku: None | str | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        monthly_remaining_qcr = self.monthly_remaining_qcr

        topup_remaining_qcr = self.topup_remaining_qcr

        total_remaining_qcr = self.total_remaining_qcr

        monthly_remaining_credits = self.monthly_remaining_credits

        topup_remaining_credits = self.topup_remaining_credits

        total_remaining_credits = self.total_remaining_credits

        plan = self.plan

        byok_enabled = self.byok_enabled

        monthly_reset_at: None | str | Unset
        if isinstance(self.monthly_reset_at, Unset):
            monthly_reset_at = UNSET
        elif isinstance(self.monthly_reset_at, datetime.datetime):
            monthly_reset_at = self.monthly_reset_at.isoformat()
        else:
            monthly_reset_at = self.monthly_reset_at

        byo_multiplier: int | None | Unset
        if isinstance(self.byo_multiplier, Unset):
            byo_multiplier = UNSET
        else:
            byo_multiplier = self.byo_multiplier

        auto_topup_sku: None | str | Unset
        if isinstance(self.auto_topup_sku, Unset):
            auto_topup_sku = UNSET
        else:
            auto_topup_sku = self.auto_topup_sku

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "monthly_remaining_qcr": monthly_remaining_qcr,
                "topup_remaining_qcr": topup_remaining_qcr,
                "total_remaining_qcr": total_remaining_qcr,
                "monthly_remaining_credits": monthly_remaining_credits,
                "topup_remaining_credits": topup_remaining_credits,
                "total_remaining_credits": total_remaining_credits,
                "plan": plan,
                "byok_enabled": byok_enabled,
            }
        )
        if monthly_reset_at is not UNSET:
            field_dict["monthly_reset_at"] = monthly_reset_at
        if byo_multiplier is not UNSET:
            field_dict["byo_multiplier"] = byo_multiplier
        if auto_topup_sku is not UNSET:
            field_dict["auto_topup_sku"] = auto_topup_sku

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        monthly_remaining_qcr = d.pop("monthly_remaining_qcr")

        topup_remaining_qcr = d.pop("topup_remaining_qcr")

        total_remaining_qcr = d.pop("total_remaining_qcr")

        monthly_remaining_credits = d.pop("monthly_remaining_credits")

        topup_remaining_credits = d.pop("topup_remaining_credits")

        total_remaining_credits = d.pop("total_remaining_credits")

        plan = d.pop("plan")

        byok_enabled = d.pop("byok_enabled")

        def _parse_monthly_reset_at(data: object) -> datetime.datetime | None | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            try:
                if not isinstance(data, str):
                    raise TypeError()
                monthly_reset_at_type_0 = datetime.datetime.fromisoformat(data)

                return monthly_reset_at_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(datetime.datetime | None | Unset, data)

        monthly_reset_at = _parse_monthly_reset_at(d.pop("monthly_reset_at", UNSET))

        def _parse_byo_multiplier(data: object) -> int | None | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(int | None | Unset, data)

        byo_multiplier = _parse_byo_multiplier(d.pop("byo_multiplier", UNSET))

        def _parse_auto_topup_sku(data: object) -> None | str | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(None | str | Unset, data)

        auto_topup_sku = _parse_auto_topup_sku(d.pop("auto_topup_sku", UNSET))

        get_billing_credits_response_200 = cls(
            monthly_remaining_qcr=monthly_remaining_qcr,
            topup_remaining_qcr=topup_remaining_qcr,
            total_remaining_qcr=total_remaining_qcr,
            monthly_remaining_credits=monthly_remaining_credits,
            topup_remaining_credits=topup_remaining_credits,
            total_remaining_credits=total_remaining_credits,
            plan=plan,
            byok_enabled=byok_enabled,
            monthly_reset_at=monthly_reset_at,
            byo_multiplier=byo_multiplier,
            auto_topup_sku=auto_topup_sku,
        )

        get_billing_credits_response_200.additional_properties = d
        return get_billing_credits_response_200

    @property
    def additional_keys(self) -> list[str]:
        return list(self.additional_properties.keys())

    def __getitem__(self, key: str) -> Any:
        return self.additional_properties[key]

    def __setitem__(self, key: str, value: Any) -> None:
        self.additional_properties[key] = value

    def __delitem__(self, key: str) -> None:
        del self.additional_properties[key]

    def __contains__(self, key: str) -> bool:
        return key in self.additional_properties
