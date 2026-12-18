"""Vision input (AI-008, ADR-0030): images are re-encoded without metadata and reach both providers.

No network: Claude runs against an httpx2 mock transport, Ollama against httpx's.
"""

from __future__ import annotations

import base64
import io
import json
from typing import Any

import httpx
import httpx2
import pytest
from anthropic import AsyncAnthropic
from PIL import Image
from pydantic import BaseModel

from heimdall.adapters.base import LlmImage
from heimdall.adapters.testing import FakeLlm
from heimdall.ai.guard import check_prompt
from heimdall.ai.images import ImagePart, assert_metadata_free, prepare_image
from heimdall.ai.policy import build_providers
from heimdall.ai.prompts import RenderedPrompt
from heimdall.ai.providers.claude import ClaudeProvider
from heimdall.ai.providers.ollama import OllamaProvider
from heimdall.ai.testing import FakeProvider
from heimdall.core.config import AiSettings, Settings
from heimdall.core.egress import ResolvedRoute
from heimdall.core.errors import InvalidInput, NotConfigured

PROMPT = RenderedPrompt(id="test.v1", system="Be brief.", user="Where is this?")
GPS_TAG = 0x8825
ORIENTATION_TAG = 0x0112


def _photo(
    size: tuple[int, int] = (400, 200),
    *,
    orientation: int | None = None,
    fmt: str = "JPEG",
    mode: str = "RGB",
) -> bytes:
    """A photo with EXIF GPS, a camera model, a comment and an ICC profile, as a phone would write."""
    img = Image.new(mode, size, (200, 30, 30, 255) if mode == "RGBA" else (200, 30, 30))
    img.paste((30, 30, 200) if mode == "RGB" else (30, 30, 200, 255), (0, 0, size[0] // 2, size[1]))
    exif = Image.Exif()
    exif[0x0110] = "SecretPhone 9"  # Model
    exif[0x0132] = "2026:12:01 10:00:00"  # DateTime
    exif.get_ifd(GPS_TAG).update({1: "N", 2: (51.0, 30.0, 0.0), 3: "E", 4: (0.0, 7.0, 0.0)})
    if orientation:
        exif[ORIENTATION_TAG] = orientation
    out = io.BytesIO()
    if fmt == "JPEG":
        img.save(out, format="JPEG", exif=exif.tobytes(), comment=b"shot at 51.5N", icc_profile=b"\0" * 128)
    else:
        img.save(out, format="PNG", exif=exif.tobytes())
    return out.getvalue()


def test_prepare_image_strips_every_kind_of_metadata() -> None:
    raw = _photo()
    assert b"SecretPhone" in raw and b"shot at" in raw
    part = prepare_image(raw, label="subject")
    assert part.media_type == "image/jpeg" and (part.width, part.height) == (400, 200)
    assert b"SecretPhone" not in part.data and b"shot at" not in part.data and b"Exif" not in part.data
    with Image.open(io.BytesIO(part.data)) as back:
        assert not back.getexif() and "icc_profile" not in back.info and "comment" not in back.info
    assert_metadata_free(part.data)


def test_prepare_image_applies_orientation_then_drops_it() -> None:
    part = prepare_image(_photo((400, 200), orientation=6), label="rotated")  # 90° clockwise
    assert (part.width, part.height) == (200, 400)


def test_prepare_image_downscales_to_the_long_edge() -> None:
    part = prepare_image(_photo((3000, 1000)), label="wide", max_edge=1000)
    assert (part.width, part.height) == (1000, 333)


def test_prepare_image_keeps_transparency_as_bare_png() -> None:
    part = prepare_image(_photo(fmt="PNG", mode="RGBA"), label="overlay")
    assert part.media_type == "image/png" and b"SecretPhone" not in part.data
    assert_metadata_free(part.data)


def test_prepare_image_rejects_what_it_cannot_decode_or_label() -> None:
    with pytest.raises(InvalidInput, match="could not be decoded"):
        prepare_image(b"not an image", label="x")
    with pytest.raises(InvalidInput, match="label"):
        prepare_image(_photo(), label="   ")


def test_image_part_can_only_come_from_prepare_image() -> None:
    with pytest.raises(TypeError):
        ImagePart(label="x", media_type="image/jpeg", data=_photo(), width=1, height=1)


def test_assert_metadata_free_catches_raw_photos() -> None:
    with pytest.raises(InvalidInput, match="metadata"):
        assert_metadata_free(_photo())
    with pytest.raises(InvalidInput, match="chunk"):
        assert_metadata_free(_photo(fmt="PNG"))
    with pytest.raises(InvalidInput):
        assert_metadata_free(b"GIF89a....")


def test_secret_guard_reads_image_labels() -> None:
    prompt = PROMPT.with_images([prepare_image(_photo(), label="key sk-ant-very-secret-123")])
    with pytest.raises(InvalidInput, match="secret"):
        check_prompt(prompt, frozenset({"sk-ant-very-secret-123"}))


async def test_claude_sends_labelled_image_blocks_before_the_text() -> None:
    seen: list[httpx2.Request] = []

    def handler(request: httpx2.Request) -> httpx2.Response:
        seen.append(request)
        return httpx2.Response(
            200,
            json={
                "id": "msg_1",
                "type": "message",
                "role": "assistant",
                "model": "claude-opus-5-5",
                "content": [{"type": "text", "text": "Lisbon"}],
                "stop_reason": "end_turn",
                "stop_sequence": None,
                "usage": {"input_tokens": 1600, "output_tokens": 3},
            },
        )

    client = AsyncAnthropic(
        api_key="sk-ant-test",
        base_url="https://api.anthropic.com",
        http_client=httpx2.AsyncClient(transport=httpx2.MockTransport(handler)),
        max_retries=0,
    )
    provider = ClaudeProvider(
        api_key="sk-ant-test",
        model="claude-opus-5-5",
        route=ResolvedRoute(label="direct", proxy=None),
        secrets=frozenset(),
        client=client,
    )
    assert provider.vision
    part = prepare_image(_photo(), label="subject")
    out = await provider.complete(PROMPT.with_images([part]))
    assert out.text == "Lisbon"
    content: list[dict[str, Any]] = json.loads(seen[0].content)["messages"][0]["content"]
    assert [b["type"] for b in content] == ["text", "image", "text"]
    assert content[0]["text"] == "Image: subject" and content[2]["text"] == "Where is this?"
    source = content[1]["source"]
    assert source["type"] == "base64" and source["media_type"] == "image/jpeg"
    assert base64.b64decode(source["data"]) == part.data


def _ollama(vision_model: str | None) -> tuple[OllamaProvider, list[httpx.Request]]:
    seen: list[httpx.Request] = []

    def handler(request: httpx.Request) -> httpx.Response:
        seen.append(request)
        body = json.loads(request.content)
        return httpx.Response(
            200,
            json={
                "model": body["model"],
                "message": {"role": "assistant", "content": "Lisbon"},
                "done": True,
                "done_reason": "stop",
            },
        )

    provider = OllamaProvider(
        url="http://ollama:11434",
        model="llama3.1:8b",
        embed_model="nomic-embed-text",
        vision_model=vision_model,
        secrets=frozenset(),
        client=httpx.AsyncClient(transport=httpx.MockTransport(handler)),
    )
    return provider, seen


async def test_ollama_sends_images_to_the_vision_model() -> None:
    provider, seen = _ollama("qwen2.5vl:7b")
    assert provider.vision
    part = prepare_image(_photo(), label="subject")
    out = await provider.complete(PROMPT.with_images([part]))
    assert out.provenance.model == "qwen2.5vl:7b"
    body = json.loads(seen[0].content)
    assert body["model"] == "qwen2.5vl:7b"
    user = body["messages"][1]
    assert user["content"].startswith("Image 1: subject\n\n") and user["content"].endswith("Where is this?")
    assert [base64.b64decode(i) for i in user["images"]] == [part.data]

    await provider.complete(PROMPT)  # text-only prompts stay on the text model
    assert json.loads(seen[1].content)["model"] == "llama3.1:8b"


async def test_ollama_without_a_vision_model_refuses_images_before_sending() -> None:
    provider, seen = _ollama(None)
    assert not provider.vision
    with pytest.raises(NotConfigured, match="OLLAMA_VISION_MODEL"):
        await provider.complete(PROMPT.with_images([prepare_image(_photo(), label="subject")]))
    assert seen == []


async def test_vision_model_setting_reaches_the_local_provider() -> None:
    settings = Settings(ai=AiSettings(ollama_url="http://ollama:11434", ollama_vision_model="qwen2.5vl:7b"))
    providers = build_providers(settings, environ={})
    local = providers.for_policy("local_only")
    assert local.vision
    await providers.aclose()


async def test_fake_provider_and_fake_llm_follow_the_vision_rules() -> None:
    fake = FakeProvider(replies=["ok"], vision=False)
    with pytest.raises(NotConfigured):
        await fake.complete(PROMPT.with_images([prepare_image(_photo(), label="subject")]))

    image = LlmImage(label="subject", data=_photo())
    blind = FakeLlm(replies=['{"place": "Lisbon"}'], has_vision=False)
    assert not await blind.vision()
    with pytest.raises(NotConfigured):
        await blind.structured("geolocate", Answer, [image])

    seeing = FakeLlm(replies=['{"place": "Lisbon"}'])
    reply = await seeing.structured("geolocate", Answer, [image])
    assert reply.data.place == "Lisbon" and seeing.calls[0]["images"] == [image]


class Answer(BaseModel):
    place: str
