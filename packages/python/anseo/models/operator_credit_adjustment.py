from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import Any, Self, TypeVar
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.operator_credit_adjustment_bucket import OperatorCreditAdjustmentBucket

T = TypeVar("T", bound="OperatorCreditAdjustment")


@_attrs_define
class OperatorCreditAdjustment:
    """
    Attributes:
        actor (str):
        bucket (OperatorCreditAdjustmentBucket):
        created_at (datetime.datetime):
        delta_credits (str): The same amount in credits, as an exact decimal string.
        delta_qcr (int): Quarter-credits: 4 are one credit.
        id (UUID):
        idempotency_key (str):
        monthly_remaining_credits (str): The same amount in credits, as an exact decimal string.
        monthly_remaining_qcr (int): Quarter-credits: 4 are one credit.
        org_id (UUID):
        reason (str):
        topup_remaining_credits (str): The same amount in credits, as an exact decimal string.
        topup_remaining_qcr (int): Quarter-credits: 4 are one credit.
    """

    actor: str
    bucket: OperatorCreditAdjustmentBucket
    created_at: datetime.datetime
    delta_credits: str
    delta_qcr: int
    id: UUID
    idempotency_key: str
    monthly_remaining_credits: str
    monthly_remaining_qcr: int
    org_id: UUID
    reason: str
    topup_remaining_credits: str
    topup_remaining_qcr: int
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        actor = self.actor

        bucket = self.bucket.value

        created_at = self.created_at.isoformat()

        delta_credits = self.delta_credits

        delta_qcr = self.delta_qcr

        id = str(self.id)

        idempotency_key = self.idempotency_key

        monthly_remaining_credits = self.monthly_remaining_credits

        monthly_remaining_qcr = self.monthly_remaining_qcr

        org_id = str(self.org_id)

        reason = self.reason

        topup_remaining_credits = self.topup_remaining_credits

        topup_remaining_qcr = self.topup_remaining_qcr

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "actor": actor,
                "bucket": bucket,
                "created_at": created_at,
                "delta_credits": delta_credits,
                "delta_qcr": delta_qcr,
                "id": id,
                "idempotency_key": idempotency_key,
                "monthly_remaining_credits": monthly_remaining_credits,
                "monthly_remaining_qcr": monthly_remaining_qcr,
                "org_id": org_id,
                "reason": reason,
                "topup_remaining_credits": topup_remaining_credits,
                "topup_remaining_qcr": topup_remaining_qcr,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        actor = d.pop("actor")

        bucket = OperatorCreditAdjustmentBucket(d.pop("bucket"))

        created_at = datetime.datetime.fromisoformat(d.pop("created_at"))

        delta_credits = d.pop("delta_credits")

        delta_qcr = d.pop("delta_qcr")

        id = UUID(d.pop("id"))

        idempotency_key = d.pop("idempotency_key")

        monthly_remaining_credits = d.pop("monthly_remaining_credits")

        monthly_remaining_qcr = d.pop("monthly_remaining_qcr")

        org_id = UUID(d.pop("org_id"))

        reason = d.pop("reason")

        topup_remaining_credits = d.pop("topup_remaining_credits")

        topup_remaining_qcr = d.pop("topup_remaining_qcr")

        operator_credit_adjustment = cls(
            actor=actor,
            bucket=bucket,
            created_at=created_at,
            delta_credits=delta_credits,
            delta_qcr=delta_qcr,
            id=id,
            idempotency_key=idempotency_key,
            monthly_remaining_credits=monthly_remaining_credits,
            monthly_remaining_qcr=monthly_remaining_qcr,
            org_id=org_id,
            reason=reason,
            topup_remaining_credits=topup_remaining_credits,
            topup_remaining_qcr=topup_remaining_qcr,
        )

        operator_credit_adjustment.additional_properties = d
        return operator_credit_adjustment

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
