from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import Any, Self, TypeVar
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

T = TypeVar("T", bound="OperatorTopupBucket")


@_attrs_define
class OperatorTopupBucket:
    """
    Attributes:
        allocation_id (UUID):
        created_at (datetime.datetime):
        expires_at (datetime.datetime):
        purchased_credits (str): The same amount in credits, as an exact decimal string.
        purchased_qcr (int): Quarter-credits: 4 are one credit.
        remaining_credits (str): The same amount in credits, as an exact decimal string.
        remaining_qcr (int): Quarter-credits: 4 are one credit.
        sku (str):
    """

    allocation_id: UUID
    created_at: datetime.datetime
    expires_at: datetime.datetime
    purchased_credits: str
    purchased_qcr: int
    remaining_credits: str
    remaining_qcr: int
    sku: str
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        allocation_id = str(self.allocation_id)

        created_at = self.created_at.isoformat()

        expires_at = self.expires_at.isoformat()

        purchased_credits = self.purchased_credits

        purchased_qcr = self.purchased_qcr

        remaining_credits = self.remaining_credits

        remaining_qcr = self.remaining_qcr

        sku = self.sku

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "allocation_id": allocation_id,
                "created_at": created_at,
                "expires_at": expires_at,
                "purchased_credits": purchased_credits,
                "purchased_qcr": purchased_qcr,
                "remaining_credits": remaining_credits,
                "remaining_qcr": remaining_qcr,
                "sku": sku,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        allocation_id = UUID(d.pop("allocation_id"))

        created_at = datetime.datetime.fromisoformat(d.pop("created_at"))

        expires_at = datetime.datetime.fromisoformat(d.pop("expires_at"))

        purchased_credits = d.pop("purchased_credits")

        purchased_qcr = d.pop("purchased_qcr")

        remaining_credits = d.pop("remaining_credits")

        remaining_qcr = d.pop("remaining_qcr")

        sku = d.pop("sku")

        operator_topup_bucket = cls(
            allocation_id=allocation_id,
            created_at=created_at,
            expires_at=expires_at,
            purchased_credits=purchased_credits,
            purchased_qcr=purchased_qcr,
            remaining_credits=remaining_credits,
            remaining_qcr=remaining_qcr,
            sku=sku,
        )

        operator_topup_bucket.additional_properties = d
        return operator_topup_bucket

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
