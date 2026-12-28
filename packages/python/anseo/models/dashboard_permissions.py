from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

T = TypeVar("T", bound="DashboardPermissions")


@_attrs_define
class DashboardPermissions:
    """
    Attributes:
        can_view_billing (bool): The caller may see billing analytics. Per-widget `billing_forbidden` withholding stays
            authoritative.
        can_write (bool): The caller may create and change dashboards.
    """

    can_view_billing: bool
    can_write: bool
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        can_view_billing = self.can_view_billing

        can_write = self.can_write

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "can_view_billing": can_view_billing,
                "can_write": can_write,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        can_view_billing = d.pop("can_view_billing")

        can_write = d.pop("can_write")

        dashboard_permissions = cls(
            can_view_billing=can_view_billing,
            can_write=can_write,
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
