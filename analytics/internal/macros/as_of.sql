{% macro as_of() -%}
  {%- if var('as_of_ts') -%}
    cast('{{ var("as_of_ts") }}' as timestamptz)
  {%- else -%}
    current_timestamp
  {%- endif -%}
{%- endmacro %}

{# SQL CASE over a var mapping. Unmapped keys yield NULL, never a guess. #}
{% macro rate_case(column, mapping) -%}
  case {{ column }}
  {%- for key, value in mapping.items() %}
    when '{{ key }}' then cast({{ value }} as numeric)
  {%- endfor %}
  end
{%- endmacro %}
