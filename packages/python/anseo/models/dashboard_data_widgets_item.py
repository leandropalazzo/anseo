from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.dashboard_data_widgets_item_widget_type import (
    DashboardDataWidgetsItemWidgetType,
)
from ..types import UNSET, Unset

if TYPE_CHECKING:
    from ..models.dashboard_data_widgets_item_error import DashboardDataWidgetsItemError
    from ..models.dashboard_data_widgets_item_options import (
        DashboardDataWidgetsItemOptions,
    )
    from ..models.widget_spec import WidgetSpec


T = TypeVar("T", bound="DashboardDataWidgetsItem")


@_attrs_define
class DashboardDataWidgetsItem:
    """
    Attributes:
        h (int):
        options (DashboardDataWidgetsItemOptions):
        title (None | str):
        w (int): x + w must not exceed 12.
        widget (None | WidgetSpec):
        widget_id (UUID):
        widget_type (DashboardDataWidgetsItemWidgetType):
        x (int):
        y (int):
        error (DashboardDataWidgetsItemError | Unset): Present when `widget` is null.
    """

    h: int
    options: DashboardDataWidgetsItemOptions
    title: None | str
    w: int
    widget: None | WidgetSpec
    widget_id: UUID
    widget_type: DashboardDataWidgetsItemWidgetType
    x: int
    y: int
    error: DashboardDataWidgetsItemError | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        from ..models.widget_spec import WidgetSpec

        h = self.h

        options = self.options.to_dict()

        title: None | str
        title = self.title

        w = self.w

        widget: dict[str, Any] | None
        if isinstance(self.widget, WidgetSpec):
            widget = self.widget.to_dict()
        else:
            widget = self.widget

        widget_id = str(self.widget_id)

        widget_type = self.widget_type.value

        x = self.x

        y = self.y

        error: dict[str, Any] | Unset = UNSET
        if not isinstance(self.error, Unset):
            error = self.error.to_dict()

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "h": h,
                "options": options,
                "title": title,
                "w": w,
                "widget": widget,
                "widget_id": widget_id,
                "widget_type": widget_type,
                "x": x,
                "y": y,
            }
        )
        if error is not UNSET:
            field_dict["error"] = error

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.dashboard_data_widgets_item_error import (
            DashboardDataWidgetsItemError,
        )
        from ..models.dashboard_data_widgets_item_options import (
            DashboardDataWidgetsItemOptions,
        )
        from ..models.widget_spec import WidgetSpec

        d = dict(src_dict)
        h = d.pop("h")

        options = DashboardDataWidgetsItemOptions.from_dict(d.pop("options"))

        def _parse_title(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        title = _parse_title(d.pop("title"))

        w = d.pop("w")

        def _parse_widget(data: object) -> None | WidgetSpec:
            if data is None:
                return data
            try:
                if not isinstance(data, dict):
                    raise TypeError()
                widget_type_0 = WidgetSpec.from_dict(data)

                return widget_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(None | WidgetSpec, data)

        widget = _parse_widget(d.pop("widget"))

        widget_id = UUID(d.pop("widget_id"))

        widget_type = DashboardDataWidgetsItemWidgetType(d.pop("widget_type"))

        x = d.pop("x")

        y = d.pop("y")

        _error = d.pop("error", UNSET)
        error: DashboardDataWidgetsItemError | Unset
        if isinstance(_error, Unset):
            error = UNSET
        else:
            error = DashboardDataWidgetsItemError.from_dict(_error)

        dashboard_data_widgets_item = cls(
            h=h,
            options=options,
            title=title,
            w=w,
            widget=widget,
            widget_id=widget_id,
            widget_type=widget_type,
            x=x,
            y=y,
            error=error,
        )

        dashboard_data_widgets_item.additional_properties = d
        return dashboard_data_widgets_item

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
