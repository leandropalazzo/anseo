from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

T = TypeVar("T", bound="DashboardItemPermissions")


@_attrs_define
class DashboardItemPermissions:
    """
    Attributes:
        can_view_billing (bool): The caller may see billing analytics. Per-widget `billing_forbidden` withholding stays
            authoritative.
        can_write (bool): The caller may create and change dashboards.
        can_share (bool): Present on a dashboard: the caller may create a share link for it.
        can_duplicate (bool): Present on a dashboard: the caller may duplicate it.
        permissions_unavailable (bool): A permission check could not be completed, so a `false` above may not be a
            denial. Retry later.
    """

    can_view_billing: bool
    can_write: bool
    can_share: bool
    can_duplicate: bool
    permissions_unavailable: bool
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        can_view_billing = self.can_view_billing

        can_write = self.can_write

        can_share = self.can_share

        can_duplicate = self.can_duplicate

        permissions_unavailable = self.permissions_unavailable

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "can_view_billing": can_view_billing,
                "can_write": can_write,
                "can_share": can_share,
                "can_duplicate": can_duplicate,
                "permissions_unavailable": permissions_unavailable,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        can_view_billing = d.pop("can_view_billing")

        can_write = d.pop("can_write")

        can_share = d.pop("can_share")

        can_duplicate = d.pop("can_duplicate")

        permissions_unavailable = d.pop("permissions_unavailable")

        dashboard_item_permissions = cls(
            can_view_billing=can_view_billing,
            can_write=can_write,
            can_share=can_share,
            can_duplicate=can_duplicate,
            permissions_unavailable=permissions_unavailable,
        )

        dashboard_item_permissions.additional_properties = d
        return dashboard_item_permissions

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
