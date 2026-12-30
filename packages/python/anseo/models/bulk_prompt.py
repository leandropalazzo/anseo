from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Self, TypeVar

from attrs import define as _attrs_define
from attrs import field as _attrs_field

from ..models.bulk_prompt_cadence import BulkPromptCadence
from ..types import UNSET, Unset

if TYPE_CHECKING:
    from ..models.bulk_prompt_engine import BulkPromptEngine


T = TypeVar("T", bound="BulkPrompt")


@_attrs_define
class BulkPrompt:
    """
    Attributes:
        text (str): Unique within the batch and the project.
        cadence (BulkPromptCadence):
        engines (list[BulkPromptEngine]):
        name (str | Unset): Unique within the project. Derived from the text when omitted.
        topic_tag (str | Unset):
        persona (str | Unset):
        country_code (str | Unset): Uppercase ISO 3166-1 alpha-2 code.
    """

    text: str
    cadence: BulkPromptCadence
    engines: list[BulkPromptEngine]
    name: str | Unset = UNSET
    topic_tag: str | Unset = UNSET
    persona: str | Unset = UNSET
    country_code: str | Unset = UNSET
    additional_properties: dict[str, Any] = _attrs_field(init=False, factory=dict)

    def to_dict(self) -> dict[str, Any]:
        text = self.text

        cadence = self.cadence.value

        engines = []
        for engines_item_data in self.engines:
            engines_item = engines_item_data.to_dict()
            engines.append(engines_item)

        name = self.name

        topic_tag = self.topic_tag

        persona = self.persona

        country_code = self.country_code

        field_dict: dict[str, Any] = {}
        field_dict.update(self.additional_properties)
        field_dict.update(
            {
                "text": text,
                "cadence": cadence,
                "engines": engines,
            }
        )
        if name is not UNSET:
            field_dict["name"] = name
        if topic_tag is not UNSET:
            field_dict["topic_tag"] = topic_tag
        if persona is not UNSET:
            field_dict["persona"] = persona
        if country_code is not UNSET:
            field_dict["country_code"] = country_code

        return field_dict

    @classmethod
    def from_dict(cls, src_dict: Mapping[str, Any]) -> Self:
        from ..models.bulk_prompt_engine import BulkPromptEngine

        d = dict(src_dict)
        text = d.pop("text")

        cadence = BulkPromptCadence(d.pop("cadence"))

        engines = []
        _engines = d.pop("engines")
        for engines_item_data in _engines:
            engines_item = BulkPromptEngine.from_dict(engines_item_data)

            engines.append(engines_item)

        name = d.pop("name", UNSET)

        topic_tag = d.pop("topic_tag", UNSET)

        persona = d.pop("persona", UNSET)

        country_code = d.pop("country_code", UNSET)

        bulk_prompt = cls(
            text=text,
            cadence=cadence,
            engines=engines,
            name=name,
            topic_tag=topic_tag,
            persona=persona,
            country_code=country_code,
        )

        bulk_prompt.additional_properties = d
        return bulk_prompt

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
