from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..types import UNSET, Unset

T = TypeVar("T", bound="BulkFieldError")


@_attrs_define
class BulkFieldError:
    """
    Attributes:
        index (int | None): Position in prompts; null for the batch itself.
        field (str):
        code (str): required, invalid_characters, invalid_item, duplicate_in_batch, duplicate_existing,
            invalid_country_code, invalid_cadence, duplicate_engine, unknown_provider, unsupported_model,
            frontier_model_requires_byok, search_not_supported, batch_size, invalid_credential_mode or
            invalid_idempotency_key.
        message (str | Unset):
    """

    index: int | None
    field: str
    code: str
    message: str | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        index: int | None
        index = self.index

        field = self.field

        code = self.code

        message = self.message

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "index": index,
                "field": field,
                "code": code,
            }
        )
        if message is not UNSET:
            field_dict["message"] = message

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)

        def _parse_index(data: object) -> int | None:
            if data is None:
                return data
            return cast(int | None, data)

        index = _parse_index(d.pop("index"))

        field = d.pop("field")

        code = d.pop("code")

        message = d.pop("message", UNSET)

        bulk_field_error = cls(
            index=index,
            field=field,
            code=code,
            message=message,
        )

        bulk_field_error.additional_properties = d
        return bulk_field_error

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
