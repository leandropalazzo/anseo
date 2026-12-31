from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.bulk_schedule_cadence import BulkScheduleCadence

T = TypeVar("T", bound="BulkSchedule")


@_attrs_define
class BulkSchedule:
    """
    Attributes:
        id (UUID):
        name (str): `bulk-<cadence>`.
        cadence (BulkScheduleCadence):
    """

    id: UUID
    name: str
    cadence: BulkScheduleCadence
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        id = str(self.id)

        name = self.name

        cadence = self.cadence.value

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "id": id,
                "name": name,
                "cadence": cadence,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        id = UUID(d.pop("id"))

        name = d.pop("name")

        cadence = BulkScheduleCadence(d.pop("cadence"))

        bulk_schedule = cls(
            id=id,
            name=name,
            cadence=cadence,
        )

        bulk_schedule.additional_properties = d
        return bulk_schedule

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
