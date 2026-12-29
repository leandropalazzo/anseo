from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.dashboard_data_compare import DashboardDataCompare
    from ..models.dashboard_data_widgets_item import DashboardDataWidgetsItem
    from ..models.dashboard_global_filters import DashboardGlobalFilters


T = TypeVar("T", bound="DashboardData")


@_attrs_define
class DashboardData:
    """
    Attributes:
        compare (DashboardDataCompare):
        dashboard_id (UUID):
        global_filters (DashboardGlobalFilters):
        widgets (list[DashboardDataWidgetsItem]):
    """

    compare: DashboardDataCompare
    dashboard_id: UUID
    global_filters: DashboardGlobalFilters
    widgets: list[DashboardDataWidgetsItem]
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        compare = self.compare.to_dict()

        dashboard_id = str(self.dashboard_id)

        global_filters = self.global_filters.to_dict()

        widgets = []
        for widgets_item_data in self.widgets:
            widgets_item = widgets_item_data.to_dict()
            widgets.append(widgets_item)

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "compare": compare,
                "dashboard_id": dashboard_id,
                "global_filters": global_filters,
                "widgets": widgets,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.dashboard_data_compare import DashboardDataCompare
        from ..models.dashboard_data_widgets_item import DashboardDataWidgetsItem
        from ..models.dashboard_global_filters import DashboardGlobalFilters

        d = dict(src_dict)
        compare = DashboardDataCompare.from_dict(d.pop("compare"))

        dashboard_id = UUID(d.pop("dashboard_id"))

        global_filters = DashboardGlobalFilters.from_dict(d.pop("global_filters"))

        widgets = []
        _widgets = d.pop("widgets")
        for widgets_item_data in _widgets:
            widgets_item = DashboardDataWidgetsItem.from_dict(widgets_item_data)

            widgets.append(widgets_item)

        dashboard_data = cls(
            compare=compare,
            dashboard_id=dashboard_id,
            global_filters=global_filters,
            widgets=widgets,
        )

        dashboard_data.additional_properties = d
        return dashboard_data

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
