from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

T = TypeVar("T", bound="CadenceFactors")


@_attrs_define
class CadenceFactors:
    """Runs per month for each cadence: daily 30, 2x_week 8, weekly 4.

    Attributes:
        daily (int):
        field_2x_week (int):
        weekly (int):
    """

    daily: int
    field_2x_week: int
    weekly: int
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        daily = self.daily

        field_2x_week = self.field_2x_week

        weekly = self.weekly

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "daily": daily,
                "2x_week": field_2x_week,
                "weekly": weekly,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        daily = d.pop("daily")

        field_2x_week = d.pop("2x_week")

        weekly = d.pop("weekly")

        cadence_factors = cls(
            daily=daily,
            field_2x_week=field_2x_week,
            weekly=weekly,
        )

        cadence_factors.additional_properties = d
        return cadence_factors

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
