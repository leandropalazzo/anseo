from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define

from ..models.operator_credit_adjustment_request_bucket import (
    OperatorCreditAdjustmentRequestBucket,
)

T = TypeVar("T", bound="OperatorCreditAdjustmentRequest")


@_attrs_define
class OperatorCreditAdjustmentRequest:
    """
    Attributes:
        bucket (OperatorCreditAdjustmentRequestBucket):
        delta_qcr (int): Quarter-credits to add, or to remove when negative. Not zero, and not below -2147483647. Only
            negative values are accepted for bucket `topup`.
        idempotency_key (str): Not blank, at most 200 bytes. Surrounding whitespace is removed. Unique within the
            organization.
        reason (str): Not blank, at most 1000 bytes. Surrounding whitespace is removed.
    """

    bucket: OperatorCreditAdjustmentRequestBucket
    delta_qcr: int
    idempotency_key: str
    reason: str

    def to_dict(self) -> dict[str, Any]:
        bucket = self.bucket.value

        delta_qcr = self.delta_qcr

        idempotency_key = self.idempotency_key

        reason = self.reason

        field_dict: dict[str, Any] = {}

        field_dict.update(
            {
                "bucket": bucket,
                "delta_qcr": delta_qcr,
                "idempotency_key": idempotency_key,
                "reason": reason,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        bucket = OperatorCreditAdjustmentRequestBucket(d.pop("bucket"))

        delta_qcr = d.pop("delta_qcr")

        idempotency_key = d.pop("idempotency_key")

        reason = d.pop("reason")

        operator_credit_adjustment_request = cls(
            bucket=bucket,
            delta_qcr=delta_qcr,
            idempotency_key=idempotency_key,
            reason=reason,
        )

        return operator_credit_adjustment_request
