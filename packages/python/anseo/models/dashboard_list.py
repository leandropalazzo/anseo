from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.dashboard_permissions import DashboardPermissions
    from ..models.dashboard_summary import DashboardSummary


T = TypeVar("T", bound="DashboardList")


@_attrs_define
class DashboardList:
    """
    Attributes:
        dashboards (list[DashboardSummary]):
        permissions (DashboardPermissions):
    """

    dashboards: list[DashboardSummary]
    permissions: DashboardPermissions
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        dashboards = []
        for dashboards_item_data in self.dashboards:
            dashboards_item = dashboards_item_data.to_dict()
            dashboards.append(dashboards_item)

        permissions = self.permissions.to_dict()

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "dashboards": dashboards,
                "permissions": permissions,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.dashboard_permissions import DashboardPermissions
        from ..models.dashboard_summary import DashboardSummary

        d = dict(src_dict)
        dashboards = []
        _dashboards = d.pop("dashboards")
        for dashboards_item_data in _dashboards:
            dashboards_item = DashboardSummary.from_dict(dashboards_item_data)

            dashboards.append(dashboards_item)

        permissions = DashboardPermissions.from_dict(d.pop("permissions"))

        dashboard_list = cls(
            dashboards=dashboards,
            permissions=permissions,
        )

        dashboard_list.additional_properties = d
        return dashboard_list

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
