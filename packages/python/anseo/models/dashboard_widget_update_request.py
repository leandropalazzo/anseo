from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast

from attrs import define as _attrs_define

from ..models.dashboard_widget_update_request_widget_type import (
    DashboardWidgetUpdateRequestWidgetType,
)
from ..types import UNSET, Unset

if TYPE_CHECKING:
    from ..models.dashboard_widget_update_request_options import (
        DashboardWidgetUpdateRequestOptions,
    )
    from ..models.dashboard_widget_update_request_params import (
        DashboardWidgetUpdateRequestParams,
    )


T = TypeVar("T", bound="DashboardWidgetUpdateRequest")


@_attrs_define
class DashboardWidgetUpdateRequest:
    """
    Attributes:
        h (int | Unset):
        options (DashboardWidgetUpdateRequestOptions | Unset):
        params (DashboardWidgetUpdateRequestParams | Unset):
        title (None | str | Unset):
        w (int | Unset): x + w must not exceed 12.
        widget_type (DashboardWidgetUpdateRequestWidgetType | Unset):
        x (int | Unset):
        y (int | Unset):
    """

    h: int | Unset = UNSET
    options: DashboardWidgetUpdateRequestOptions | Unset = UNSET
    params: DashboardWidgetUpdateRequestParams | Unset = UNSET
    title: None | str | Unset = UNSET
    w: int | Unset = UNSET
    widget_type: DashboardWidgetUpdateRequestWidgetType | Unset = UNSET
    x: int | Unset = UNSET
    y: int | Unset = UNSET

    def to_dict(self) -> dict[str, Any]:
        h = self.h

        options: dict[str, Any] | Unset = UNSET
        if not isinstance(self.options, Unset):
            options = self.options.to_dict()

        params: dict[str, Any] | Unset = UNSET
        if not isinstance(self.params, Unset):
            params = self.params.to_dict()

        title: None | str | Unset
        if isinstance(self.title, Unset):
            title = UNSET
        else:
            title = self.title

        w = self.w

        widget_type: str | Unset = UNSET
        if not isinstance(self.widget_type, Unset):
            widget_type = self.widget_type.value

        x = self.x

        y = self.y

        field_dict: dict[str, Any] = {}

        field_dict.update({})
        if h is not UNSET:
            field_dict["h"] = h
        if options is not UNSET:
            field_dict["options"] = options
        if params is not UNSET:
            field_dict["params"] = params
        if title is not UNSET:
            field_dict["title"] = title
        if w is not UNSET:
            field_dict["w"] = w
        if widget_type is not UNSET:
            field_dict["widget_type"] = widget_type
        if x is not UNSET:
            field_dict["x"] = x
        if y is not UNSET:
            field_dict["y"] = y

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.dashboard_widget_update_request_options import (
            DashboardWidgetUpdateRequestOptions,
        )
        from ..models.dashboard_widget_update_request_params import (
            DashboardWidgetUpdateRequestParams,
        )

        d = dict(src_dict)
        h = d.pop("h", UNSET)

        _options = d.pop("options", UNSET)
        options: DashboardWidgetUpdateRequestOptions | Unset
        if isinstance(_options, Unset):
            options = UNSET
        else:
            options = DashboardWidgetUpdateRequestOptions.from_dict(_options)

        _params = d.pop("params", UNSET)
        params: DashboardWidgetUpdateRequestParams | Unset
        if isinstance(_params, Unset):
            params = UNSET
        else:
            params = DashboardWidgetUpdateRequestParams.from_dict(_params)

        def _parse_title(data: object) -> None | str | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(None | str | Unset, data)

        title = _parse_title(d.pop("title", UNSET))

        w = d.pop("w", UNSET)

        _widget_type = d.pop("widget_type", UNSET)
        widget_type: DashboardWidgetUpdateRequestWidgetType | Unset
        if isinstance(_widget_type, Unset):
            widget_type = UNSET
        else:
            widget_type = DashboardWidgetUpdateRequestWidgetType(_widget_type)

        x = d.pop("x", UNSET)

        y = d.pop("y", UNSET)

        dashboard_widget_update_request = cls(
            h=h,
            options=options,
            params=params,
            title=title,
            w=w,
            widget_type=widget_type,
            x=x,
            y=y,
        )

        return dashboard_widget_update_request
