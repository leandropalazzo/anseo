from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

T = TypeVar("T", bound="RunNowResponse")


@_attrs_define
class RunNowResponse:
    """Story 60.3 — outcome of a manual schedule run-now trigger.

    Attributes:
        tick_id (UUID):
        prompt_run_count (int):
        failed_run_count (int):
        paused_count (int): Number of runs paused due to insufficient credits.
    """

    tick_id: UUID
    prompt_run_count: int
    failed_run_count: int
    paused_count: int
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        tick_id = str(self.tick_id)

        prompt_run_count = self.prompt_run_count

        failed_run_count = self.failed_run_count

        paused_count = self.paused_count

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "tick_id": tick_id,
                "prompt_run_count": prompt_run_count,
                "failed_run_count": failed_run_count,
                "paused_count": paused_count,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        tick_id = UUID(d.pop("tick_id"))

        prompt_run_count = d.pop("prompt_run_count")

        failed_run_count = d.pop("failed_run_count")

        paused_count = d.pop("paused_count")

        run_now_response = cls(
            tick_id=tick_id,
            prompt_run_count=prompt_run_count,
            failed_run_count=failed_run_count,
            paused_count=paused_count,
        )

        run_now_response.additional_properties = d
        return run_now_response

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
