from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..types import UNSET, Unset

T = TypeVar("T", bound="AnalyticsAskResponseFairUse")


@_attrs_define
class AnalyticsAskResponseFairUse:
    """
    Attributes:
        daily_limit (int | Unset):
        daily_remaining (int | Unset):
        daily_reset_at (datetime.datetime | Unset):
        limit (int | Unset):
        remaining (int | Unset):
        reset_at (datetime.datetime | Unset):
    """

    daily_limit: int | Unset = UNSET
    daily_remaining: int | Unset = UNSET
    daily_reset_at: datetime.datetime | Unset = UNSET
    limit: int | Unset = UNSET
    remaining: int | Unset = UNSET
    reset_at: datetime.datetime | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        daily_limit = self.daily_limit

        daily_remaining = self.daily_remaining

        daily_reset_at: str | Unset = UNSET
        if not isinstance(self.daily_reset_at, Unset):
            daily_reset_at = self.daily_reset_at.isoformat()

        limit = self.limit

        remaining = self.remaining

        reset_at: str | Unset = UNSET
        if not isinstance(self.reset_at, Unset):
            reset_at = self.reset_at.isoformat()

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update({})
        if daily_limit is not UNSET:
            field_dict["daily_limit"] = daily_limit
        if daily_remaining is not UNSET:
            field_dict["daily_remaining"] = daily_remaining
        if daily_reset_at is not UNSET:
            field_dict["daily_reset_at"] = daily_reset_at
        if limit is not UNSET:
            field_dict["limit"] = limit
        if remaining is not UNSET:
            field_dict["remaining"] = remaining
        if reset_at is not UNSET:
            field_dict["reset_at"] = reset_at

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        daily_limit = d.pop("daily_limit", UNSET)

        daily_remaining = d.pop("daily_remaining", UNSET)

        _daily_reset_at = d.pop("daily_reset_at", UNSET)
        daily_reset_at: datetime.datetime | Unset
        if isinstance(_daily_reset_at, Unset):
            daily_reset_at = UNSET
        else:
            daily_reset_at = datetime.datetime.fromisoformat(_daily_reset_at)

        limit = d.pop("limit", UNSET)

        remaining = d.pop("remaining", UNSET)

        _reset_at = d.pop("reset_at", UNSET)
        reset_at: datetime.datetime | Unset
        if isinstance(_reset_at, Unset):
            reset_at = UNSET
        else:
            reset_at = datetime.datetime.fromisoformat(_reset_at)

        analytics_ask_response_fair_use = cls(
            daily_limit=daily_limit,
            daily_remaining=daily_remaining,
            daily_reset_at=daily_reset_at,
            limit=limit,
            remaining=remaining,
            reset_at=reset_at,
        )

        analytics_ask_response_fair_use.additional_properties = d
        return analytics_ask_response_fair_use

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
