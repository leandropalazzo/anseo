from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..types import UNSET, Unset

T = TypeVar("T", bound="DashboardPermissions")


@_attrs_define
class DashboardPermissions:
    """
    Attributes:
        can_view_billing (bool): The caller may see billing analytics. Per-widget `billing_forbidden` withholding stays
            authoritative.
        can_write (bool): The caller may create and change dashboards.
        can_share (bool | Unset): Present on a dashboard: the caller may create a share link for it.
        can_duplicate (bool | Unset): Present on a dashboard: the caller may duplicate it.
    """

    can_view_billing: bool
    can_write: bool
    can_share: bool | Unset = UNSET
    can_duplicate: bool | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        can_view_billing = self.can_view_billing

        can_write = self.can_write

        can_share = self.can_share

        can_duplicate = self.can_duplicate

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "can_view_billing": can_view_billing,
                "can_write": can_write,
            }
        )
        if can_share is not UNSET:
            field_dict["can_share"] = can_share
        if can_duplicate is not UNSET:
            field_dict["can_duplicate"] = can_duplicate

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        can_view_billing = d.pop("can_view_billing")

        can_write = d.pop("can_write")

        can_share = d.pop("can_share", UNSET)

        can_duplicate = d.pop("can_duplicate", UNSET)

        dashboard_permissions = cls(
            can_view_billing=can_view_billing,
            can_write=can_write,
            can_share=can_share,
            can_duplicate=can_duplicate,
        )

        dashboard_permissions.additional_properties = d
        return dashboard_permissions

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
