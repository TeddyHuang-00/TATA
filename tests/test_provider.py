from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import httpx2
import openai
import pytest
from instructor import Mode
from pydantic import BaseModel, ValidationError
from src.shared import provider
from src.shared.provider import ProviderInfo, get_providers


class TestProviderInfoTemperature:
    """Tests for the temperature field on ProviderInfo."""

    def test_temperature_defaults_to_none(self) -> None:
        info = ProviderInfo(
            base_url="http://localhost",
            api_key="sk-test",
            model="gpt-4",
            mode=Mode.TOOLS,
        )
        assert info.temperature is None

    def test_temperature_accepts_zero(self) -> None:
        info = ProviderInfo(
            base_url="http://localhost",
            api_key="sk-test",
            model="gpt-4",
            mode=Mode.TOOLS,
            temperature=0.0,
        )
        assert info.temperature == pytest.approx(0.0)

    def test_temperature_accepts_max(self) -> None:
        info = ProviderInfo(
            base_url="http://localhost",
            api_key="sk-test",
            model="gpt-4",
            mode=Mode.TOOLS,
            temperature=2.0,
        )
        assert info.temperature == pytest.approx(2.0)

    def test_temperature_rejects_negative(self) -> None:
        with pytest.raises(ValidationError):
            ProviderInfo(
                base_url="http://localhost",
                api_key="sk-test",
                model="gpt-4",
                mode=Mode.TOOLS,
                temperature=-0.1,
            )

    def test_temperature_rejects_above_max(self) -> None:
        with pytest.raises(ValidationError):
            ProviderInfo(
                base_url="http://localhost",
                api_key="sk-test",
                model="gpt-4",
                mode=Mode.TOOLS,
                temperature=2.1,
            )


def _write_provider(base: Path, name: str, text: str) -> None:
    base.mkdir(parents=True, exist_ok=True)
    (base / f"{name}.toml").write_text(text, encoding="utf-8")


class TestGetProviders:
    """Folder loading: one flat provider file per name (data/providers/)."""

    def test_loads_names_from_stems(self, tmp_path: Path) -> None:
        _write_provider(
            tmp_path,
            "ollama",
            'base_url = "http://localhost:11434/v1"\n'
            'api_key = "ollama"\n'
            'model = "qwen3.8:latest"\n'
            'mode = "markdown_json_mode"\n',
        )
        _write_provider(
            tmp_path,
            "deepseek",
            'base_url = "https://api.deepseek.com"\n'
            'api_key = "${DEEPSEEK_API_KEY}"\n'
            'model = "deepseek-chat"\n'
            'mode = "tool_call"\n'
            "temperature = 0.3\n",
        )
        providers = get_providers(tmp_path)
        assert sorted(providers.providers) == ["deepseek", "ollama"]
        assert providers.providers["ollama"].base_url == "http://localhost:11434/v1"
        assert providers.providers["deepseek"].temperature == pytest.approx(0.3)

    def test_missing_dir_raises_file_not_found(self, tmp_path: Path) -> None:
        with pytest.raises(FileNotFoundError, match="no provider files"):
            get_providers(tmp_path / "nope")

    def test_bad_file_raises_value_error(self, tmp_path: Path) -> None:
        _write_provider(tmp_path, "broken", "not toml\n")
        with pytest.raises(ValueError, match="invalid provider file"):
            get_providers(tmp_path)

    def test_env_placeholder_resolved_through_getitem(self, tmp_path: Path) -> None:
        _write_provider(
            tmp_path,
            "deepseek",
            'base_url = "https://api.deepseek.com"\n'
            'api_key = "${TEST_PROVIDER_KEY}"\n'
            'model = "deepseek-chat"\n'
            'mode = "tool_call"\n',
        )
        providers = get_providers(tmp_path)
        resolved = providers["deepseek"]
        assert resolved.api_key == ""  # unset env -> empty, then resolved
        assert resolved.model == "deepseek-chat"


class _Answer(BaseModel):
    value: int


def _stub_transport(
    monkeypatch: pytest.MonkeyPatch, bodies: list[dict[str, Any]]
) -> None:
    """Route the real openai client at the wire so temperature is observable."""

    def handler(request: httpx2.Request) -> httpx2.Response:
        bodies.append(json.loads(request.content))
        return httpx2.Response(
            200,
            json={
                "id": "chatcmpl-1",
                "object": "chat.completion",
                "created": 0,
                "model": "m",
                "choices": [
                    {
                        "index": 0,
                        "finish_reason": "tool_calls",
                        "message": {
                            "role": "assistant",
                            "content": None,
                            "tool_calls": [
                                {
                                    "id": "call_1",
                                    "type": "function",
                                    "function": {
                                        "name": "_Answer",
                                        "arguments": json.dumps({"value": 7}),
                                    },
                                }
                            ],
                        },
                    }
                ],
                "usage": {
                    "prompt_tokens": 1,
                    "completion_tokens": 1,
                    "total_tokens": 2,
                },
            },
        )

    real_openai = openai.OpenAI

    def factory(**kwargs: object) -> openai.OpenAI:
        return real_openai(
            **kwargs, http_client=httpx2.Client(transport=httpx2.MockTransport(handler))
        )

    monkeypatch.setattr(provider, "OpenAI", factory)


class TestBuildProviderClientTemperature:
    """openai>=3 dropped constructor temperature; the per-call patch must reach the wire."""

    def test_fallback_puts_temperature_on_the_wire(
        self, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        bodies: list[dict[str, Any]] = []
        _stub_transport(monkeypatch, bodies)
        client = provider.build_provider_client(
            "http://localhost:8080/v1", "sk-test", Mode.TOOLS, temperature=0.0
        )
        out = client.chat.completions.create(
            model="m",
            response_model=_Answer,
            messages=[{"role": "user", "content": "hi"}],
        )
        assert out.value == 7
        assert bodies[-1]["temperature"] == pytest.approx(0.0)

    def test_no_temperature_key_when_unset(
        self, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        bodies: list[dict[str, Any]] = []
        _stub_transport(monkeypatch, bodies)
        client = provider.build_provider_client(
            "http://localhost:11434/v1", "ollama", Mode.TOOLS
        )
        client.chat.completions.create(
            model="m",
            response_model=_Answer,
            messages=[{"role": "user", "content": "hi"}],
        )
        assert "temperature" not in bodies[-1]

    def test_unrelated_type_error_is_not_swallowed(
        self, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        def factory(**kwargs: object) -> None:
            msg = "unexpected keyword argument 'api_key'"
            raise TypeError(msg)

        monkeypatch.setattr(provider, "OpenAI", factory)
        with pytest.raises(TypeError, match="api_key"):
            provider.build_provider_client(
                "http://localhost:8080/v1", "sk-test", Mode.TOOLS, temperature=0.0
            )
