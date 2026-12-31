from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar, cast

from attrs import define as _attrs_define
from attrs import field as _attrs_field

if TYPE_CHECKING:
    from ..models.bulk_schedule import BulkSchedule
    from ..models.credit_estimate import CreditEstimate


T = TypeVar("T", bound="BulkPromptImportResponse")


@_attrs_define
class BulkPromptImportResponse:
    """
    Attributes:
        dry_run (bool):
        prompts_saved (int):
        schedules (list[BulkSchedule]):
        estimate (CreditEstimate | None): Null only on an idempotent replay the current plan can no longer price.
    """

    dry_run: bool
    prompts_saved: int
    schedules: list[BulkSchedule]
    estimate: CreditEstimate | None
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        from ..models.credit_estimate import CreditEstimate

        dry_run = self.dry_run

        prompts_saved = self.prompts_saved

        schedules = []
        for schedules_item_data in self.schedules:
            schedules_item = schedules_item_data.to_dict()
            schedules.append(schedules_item)

        estimate: dict[str, Any] | None
        if isinstance(self.estimate, CreditEstimate):
            estimate = self.estimate.to_dict()
        else:
            estimate = self.estimate

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "dry_run": dry_run,
                "prompts_saved": prompts_saved,
                "schedules": schedules,
                "estimate": estimate,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.bulk_schedule import BulkSchedule
        from ..models.credit_estimate import CreditEstimate

        d = dict(src_dict)
        dry_run = d.pop("dry_run")

        prompts_saved = d.pop("prompts_saved")

        schedules = []
        _schedules = d.pop("schedules")
        for schedules_item_data in _schedules:
            schedules_item = BulkSchedule.from_dict(schedules_item_data)

            schedules.append(schedules_item)

        def _parse_estimate(data: object) -> CreditEstimate | None:
            if data is None:
                return data
            try:
                if not isinstance(data, dict):
                    raise TypeError()
                estimate_type_0 = CreditEstimate.from_dict(data)

                return estimate_type_0
            except (TypeError, ValueError, AttributeError, KeyError):
                pass
            return cast(CreditEstimate | None, data)

        estimate = _parse_estimate(d.pop("estimate"))

        bulk_prompt_import_response = cls(
            dry_run=dry_run,
            prompts_saved=prompts_saved,
            schedules=schedules,
            estimate=estimate,
        )

        bulk_prompt_import_response.additional_properties = d
        return bulk_prompt_import_response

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
