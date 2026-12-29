from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.analytics_fair_use_error_credits_charged import (
    AnalyticsFairUseErrorCreditsCharged,
)
from ..models.analytics_fair_use_error_error import AnalyticsFairUseErrorError

T = TypeVar("T", bound="AnalyticsFairUseError")


@_attrs_define
class AnalyticsFairUseError:
    """
    Attributes:
        credits_charged (AnalyticsFairUseErrorCreditsCharged):
        error (AnalyticsFairUseErrorError):
        message (str):
        retry_after_seconds (int):
    """

    credits_charged: AnalyticsFairUseErrorCreditsCharged
    error: AnalyticsFairUseErrorError
    message: str
    retry_after_seconds: int
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        credits_charged = self.credits_charged.value

        error = self.error.value

        message = self.message

        retry_after_seconds = self.retry_after_seconds

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "credits_charged": credits_charged,
                "error": error,
                "message": message,
                "retry_after_seconds": retry_after_seconds,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        credits_charged = AnalyticsFairUseErrorCreditsCharged(d.pop("credits_charged"))

        error = AnalyticsFairUseErrorError(d.pop("error"))

        message = d.pop("message")

        retry_after_seconds = d.pop("retry_after_seconds")

        analytics_fair_use_error = cls(
            credits_charged=credits_charged,
            error=error,
            message=message,
            retry_after_seconds=retry_after_seconds,
        )

        analytics_fair_use_error.additional_properties = d
        return analytics_fair_use_error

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
