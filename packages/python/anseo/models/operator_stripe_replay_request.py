from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Self, TypeVar

from attrs import define as _attrs_define

T = TypeVar("T", bound="OperatorStripeReplayRequest")


@_attrs_define
class OperatorStripeReplayRequest:
    """
    Attributes:
        reason (str): Not blank, at most 1000 bytes. Surrounding whitespace is removed.
    """

    reason: str

    def to_dict(self) -> dict[str, Any]:
        reason = self.reason

        field_dict: dict[str, Any] = {}

        field_dict.update(
            {
                "reason": reason,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        d = dict(src_dict)
        reason = d.pop("reason")

        operator_stripe_replay_request = cls(
            reason=reason,
        )

        return operator_stripe_replay_request
