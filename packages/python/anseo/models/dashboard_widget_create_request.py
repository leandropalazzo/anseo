from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast

from attrs import define as _attrs_define

from ..models.dashboard_widget_create_request_widget_type import (
    DashboardWidgetCreateRequestWidgetType,
)
from ..types import UNSET, Unset

if TYPE_CHECKING:
    from ..models.dashboard_widget_create_request_options import (
        DashboardWidgetCreateRequestOptions,
    )
    from ..models.dashboard_widget_create_request_params import (
        DashboardWidgetCreateRequestParams,
    )


T = TypeVar("T", bound="DashboardWidgetCreateRequest")


@_attrs_define
class DashboardWidgetCreateRequest:
    """
    Attributes:
        recipe_id (str):
        widget_type (DashboardWidgetCreateRequestWidgetType):
        h (int | Unset):
        options (DashboardWidgetCreateRequestOptions | Unset):
        params (DashboardWidgetCreateRequestParams | Unset):
        recipe_version (int | Unset):
        title (None | str | Unset):
        w (int | Unset): x + w must not exceed 12.
        x (int | Unset):
        y (int | Unset):
    """

    recipe_id: str
    widget_type: DashboardWidgetCreateRequestWidgetType
    h: int | Unset = UNSET
    options: DashboardWidgetCreateRequestOptions | Unset = UNSET
    params: DashboardWidgetCreateRequestParams | Unset = UNSET
    recipe_version: int | Unset = UNSET
    title: None | str | Unset = UNSET
    w: int | Unset = UNSET
    x: int | Unset = UNSET
    y: int | Unset = UNSET

    def to_dict(self) -> dict[str, Any]:
        recipe_id = self.recipe_id

        widget_type = self.widget_type.value

        h = self.h

        options: dict[str, Any] | Unset = UNSET
        if not isinstance(self.options, Unset):
            options = self.options.to_dict()

        params: dict[str, Any] | Unset = UNSET
        if not isinstance(self.params, Unset):
            params = self.params.to_dict()

        recipe_version = self.recipe_version

        title: None | str | Unset
        if isinstance(self.title, Unset):
            title = UNSET
        else:
            title = self.title

        w = self.w

        x = self.x

        y = self.y

        field_dict: dict[str, Any] = {}

        field_dict.update(
            {
                "recipe_id": recipe_id,
                "widget_type": widget_type,
            }
        )
        if h is not UNSET:
            field_dict["h"] = h
        if options is not UNSET:
            field_dict["options"] = options
        if params is not UNSET:
            field_dict["params"] = params
        if recipe_version is not UNSET:
            field_dict["recipe_version"] = recipe_version
        if title is not UNSET:
            field_dict["title"] = title
        if w is not UNSET:
            field_dict["w"] = w
        if x is not UNSET:
            field_dict["x"] = x
        if y is not UNSET:
            field_dict["y"] = y

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.dashboard_widget_create_request_options import (
            DashboardWidgetCreateRequestOptions,
        )
        from ..models.dashboard_widget_create_request_params import (
            DashboardWidgetCreateRequestParams,
        )

        d = dict(src_dict)
        recipe_id = d.pop("recipe_id")

        widget_type = DashboardWidgetCreateRequestWidgetType(d.pop("widget_type"))

        h = d.pop("h", UNSET)

        _options = d.pop("options", UNSET)
        options: DashboardWidgetCreateRequestOptions | Unset
        if isinstance(_options, Unset):
            options = UNSET
        else:
            options = DashboardWidgetCreateRequestOptions.from_dict(_options)

        _params = d.pop("params", UNSET)
        params: DashboardWidgetCreateRequestParams | Unset
        if isinstance(_params, Unset):
            params = UNSET
        else:
            params = DashboardWidgetCreateRequestParams.from_dict(_params)

        recipe_version = d.pop("recipe_version", UNSET)

        def _parse_title(data: object) -> None | str | Unset:
            if data is None:
                return data
            if isinstance(data, Unset):
                return data
            return cast(None | str | Unset, data)

        title = _parse_title(d.pop("title", UNSET))

        w = d.pop("w", UNSET)

        x = d.pop("x", UNSET)

        y = d.pop("y", UNSET)

        dashboard_widget_create_request = cls(
            recipe_id=recipe_id,
            widget_type=widget_type,
            h=h,
            options=options,
            params=params,
            recipe_version=recipe_version,
            title=title,
            w=w,
            x=x,
            y=y,
        )

        return dashboard_widget_create_request
