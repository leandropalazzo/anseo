from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define

from ..types import UNSET, Unset

if TYPE_CHECKING:
    from ..models.analytics_run_request_parameters import AnalyticsRunRequestParameters


T = TypeVar("T", bound="AnalyticsRunRequest")


@_attrs_define
class AnalyticsRunRequest:
    """
    Attributes:
        parameters (AnalyticsRunRequestParameters | Unset):
    """

    parameters: AnalyticsRunRequestParameters | Unset = UNSET

    def to_dict(self) -> dict[str, Any]:
        parameters: dict[str, Any] | Unset = UNSET
        if not isinstance(self.parameters, Unset):
            parameters = self.parameters.to_dict()

        field_dict: dict[str, Any] = {}

        field_dict.update({})
        if parameters is not UNSET:
            field_dict["parameters"] = parameters

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.analytics_run_request_parameters import (
            AnalyticsRunRequestParameters,
        )

        d = dict(src_dict)
        _parameters = d.pop("parameters", UNSET)
        parameters: AnalyticsRunRequestParameters | Unset
        if isinstance(_parameters, Unset):
            parameters = UNSET
        else:
            parameters = AnalyticsRunRequestParameters.from_dict(_parameters)

        analytics_run_request = cls(
            parameters=parameters,
        )

        return analytics_run_request
