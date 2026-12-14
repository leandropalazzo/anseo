from __future__ import annotations

import datetime
from collections.abc import Mapping
from typing import Any, TypeVar, cast
from uuid import UUID

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.accuracy_verdict_severity import AccuracyVerdictSeverity

T = TypeVar("T", bound="AccuracyVerdict")


@_attrs_define
class AccuracyVerdict:
    """One stored brand-accuracy verdict: how a claim an AI engine made about the brand compares with the registered ground
    truth.

        Attributes:
            id (UUID):
            entity (str): The brand or entity the claim is about.
            status (str): Verdict state: accurate, inaccurate or unverifiable. The set of values may grow; clients should
                treat unknown values as opaque.
            rationale (str): Human-readable reason for the verdict.
            matched_fact (None | str): The ground-truth fact the claim was compared with, when one matched.
            provider (None | str): The LLM provider whose response contained the claim.
            severity (AccuracyVerdictSeverity):
            evaluated_at (datetime.datetime):
    """

    id: UUID
    entity: str
    status: str
    rationale: str
    matched_fact: None | str
    provider: None | str
    severity: AccuracyVerdictSeverity
    evaluated_at: datetime.datetime
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        id = str(self.id)

        entity = self.entity

        status = self.status

        rationale = self.rationale

        matched_fact: None | str
        matched_fact = self.matched_fact

        provider: None | str
        provider = self.provider

        severity = self.severity.value

        evaluated_at = self.evaluated_at.isoformat()

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "id": id,
                "entity": entity,
                "status": status,
                "rationale": rationale,
                "matched_fact": matched_fact,
                "provider": provider,
                "severity": severity,
                "evaluated_at": evaluated_at,
            }
        )

        return field_dict

    @classmethod
    def from_dict(cls: type[T], src_dict: Mapping[str, Any]) -> T:
        d = dict(src_dict)
        id = UUID(d.pop("id"))

        entity = d.pop("entity")

        status = d.pop("status")

        rationale = d.pop("rationale")

        def _parse_matched_fact(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        matched_fact = _parse_matched_fact(d.pop("matched_fact"))

        def _parse_provider(data: object) -> None | str:
            if data is None:
                return data
            return cast(None | str, data)

        provider = _parse_provider(d.pop("provider"))

        severity = AccuracyVerdictSeverity(d.pop("severity"))

        evaluated_at = datetime.datetime.fromisoformat(d.pop("evaluated_at"))

        accuracy_verdict = cls(
            id=id,
            entity=entity,
            status=status,
            rationale=rationale,
            matched_fact=matched_fact,
            provider=provider,
            severity=severity,
            evaluated_at=evaluated_at,
        )

        accuracy_verdict.additional_properties = d
        return accuracy_verdict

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
