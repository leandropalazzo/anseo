from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.dashboard_data_compare_applied import DashboardDataCompareApplied
from ..models.dashboard_data_compare_requested import DashboardDataCompareRequested

T = TypeVar("T", bound="DashboardDataCompare")


@_attrs_define
class DashboardDataCompare:
    """
    Attributes:
        applied (DashboardDataCompareApplied):
        requested (DashboardDataCompareRequested):
    """

    applied: DashboardDataCompareApplied
    requested: DashboardDataCompareRequested
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        applied = self.applied.value

        requested = self.requested.value

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "applied": applied,
                "requested": requested,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        applied = DashboardDataCompareApplied(d.pop("applied"))

        requested = DashboardDataCompareRequested(d.pop("requested"))

        dashboard_data_compare = cls(
            applied=applied,
            requested=requested,
        )

        dashboard_data_compare.additional_properties = d
        return dashboard_data_compare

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
