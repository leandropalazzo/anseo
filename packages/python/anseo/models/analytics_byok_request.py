from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define

T = TypeVar("T", bound="AnalyticsByokRequest")


@_attrs_define
class AnalyticsByokRequest:
    """
    Attributes:
        api_key (str):
        base_url (str): Public https URL ending in /v1.
        model (str):
    """

    api_key: str
    base_url: str
    model: str

    def to_dict(self) -> dict[str, Any]:
        api_key = self.api_key

        base_url = self.base_url

        model = self.model

        field_dict: dict[str, Any] = {}

        field_dict.update(
            {
                "api_key": api_key,
                "base_url": base_url,
                "model": model,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        api_key = d.pop("api_key")

        base_url = d.pop("base_url")

        model = d.pop("model")

        analytics_byok_request = cls(
            api_key=api_key,
            base_url=base_url,
            model=model,
        )

        return analytics_byok_request
