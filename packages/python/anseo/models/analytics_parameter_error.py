from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.analytics_parameter_error_error import AnalyticsParameterErrorError

if TYPE_CHECKING:
    from ..models.analytics_parameter_error_type_mismatches_item import (
        AnalyticsParameterErrorTypeMismatchesItem,
    )


T = TypeVar("T", bound="AnalyticsParameterError")


@_attrs_define
class AnalyticsParameterError:
    """
    Attributes:
        error (AnalyticsParameterErrorError):
        message (str):
        missing_parameters (list[str]):
        type_mismatches (list[AnalyticsParameterErrorTypeMismatchesItem]):
        unused_parameters (list[str]):
    """

    error: AnalyticsParameterErrorError
    message: str
    missing_parameters: list[str]
    type_mismatches: list[AnalyticsParameterErrorTypeMismatchesItem]
    unused_parameters: list[str]
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        error = self.error.value

        message = self.message

        missing_parameters = self.missing_parameters

        type_mismatches = []
        for type_mismatches_item_data in self.type_mismatches:
            type_mismatches_item = type_mismatches_item_data.to_dict()
            type_mismatches.append(type_mismatches_item)

        unused_parameters = self.unused_parameters

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "error": error,
                "message": message,
                "missing_parameters": missing_parameters,
                "type_mismatches": type_mismatches,
                "unused_parameters": unused_parameters,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.analytics_parameter_error_type_mismatches_item import (
            AnalyticsParameterErrorTypeMismatchesItem,
        )

        d = dict(src_dict)
        error = AnalyticsParameterErrorError(d.pop("error"))

        message = d.pop("message")

        missing_parameters = cast(list[str], d.pop("missing_parameters"))

        type_mismatches = []
        _type_mismatches = d.pop("type_mismatches")
        for type_mismatches_item_data in _type_mismatches:
            type_mismatches_item = AnalyticsParameterErrorTypeMismatchesItem.from_dict(
                type_mismatches_item_data
            )

            type_mismatches.append(type_mismatches_item)

        unused_parameters = cast(list[str], d.pop("unused_parameters"))

        analytics_parameter_error = cls(
            error=error,
            message=message,
            missing_parameters=missing_parameters,
            type_mismatches=type_mismatches,
            unused_parameters=unused_parameters,
        )

        analytics_parameter_error.additional_properties = d
        return analytics_parameter_error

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
