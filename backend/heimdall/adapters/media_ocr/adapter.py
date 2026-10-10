"""media_ocr (M1.3, MV-016, EVD-008): text in an image of the case, e.g. a keyframe, with Tesseract.

Small images are enlarged first (Tesseract reads letters of ~20 px or more best), and the EXIF
orientation is applied, so line boxes match the image as a browser shows it. Lines Tesseract is
unsure of are dropped. The text is captured as derived evidence of the image (`transform` = tool,
version, languages and parameters), and an `OcrText` result carries it with each line's box and
confidence. Searching it arrives with global search (CORE-007, M2.9).
"""

from __future__ import annotations

import asyncio
from pathlib import Path
from typing import ClassVar

from PIL import Image, ImageOps, UnidentifiedImageError
from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, Health, RunContext, RunSummary, load_meta
from heimdall.adapters.media_ocr.parse import (
    LANGS,
    OcrLine,
    lines_of,
    parse_languages,
    parse_tsv,
    scale_for,
    split_languages,
    tesseract_argv,
    text_of,
)
from heimdall.adapters.tool_kit import run_tool, tool_version
from heimdall.core.egress import tool_env
from heimdall.core.errors import InvalidInput, ParseError, SourceUnavailable, Timeout

# Formats Tesseract (Leptonica) reads directly; anything else Pillow can open is converted to PNG.
EXIF_ORIENTATION = 0x0112
NATIVE = {"image/jpeg", "image/png", "image/tiff", "image/bmp", "image/gif", "image/webp"}


class OcrInput(BaseModel):
    image_sha256: str = Field(
        pattern=r"^[0-9a-f]{64}$", title="Image", description="An image or keyframe in this case"
    )
    languages: str | None = Field(
        default=None,
        pattern=LANGS.pattern,
        title="Languages",
        description="Tesseract language codes joined by +, e.g. eng+rus+ara (the default)",
    )


class OcrText(BaseModel):
    image_sha256: str
    text_sha256: str | None  # the text as derived evidence; None when no text was found
    text: str
    languages: list[str]
    lines: list[OcrLine]
    mean_confidence: float | None


class MediaOcr(Adapter):
    meta = load_meta(__file__)
    Input = OcrInput
    Result = OcrText
    _version: ClassVar[str | None] = None
    _installed: ClassVar[set[str] | None] = None

    async def run(self, ctx: RunContext, inp: OcrInput) -> RunSummary:
        cfg = ctx.config
        languages = inp.languages or str(cfg["languages"])
        psm, min_conf = int(cfg["psm"]), float(cfg["min_confidence"])
        image = await ctx.read_evidence(inp.image_sha256)
        if image is None:
            raise InvalidInput(f"no evidence {inp.image_sha256[:12]}… in this case")
        if not image.ref.mime.startswith("image/"):
            raise InvalidInput(f"evidence {inp.image_sha256[:12]}… is {image.ref.mime}, not an image")
        try:
            wanted = split_languages(languages)
        except ValueError as exc:
            raise InvalidInput(str(exc)) from exc
        version = await self.tool_version(ctx)
        if ctx.cancelled.is_set():
            return RunSummary(message="cancelled", tool_version=version)
        installed = await self.installed_languages(ctx)
        if missing := [lang for lang in wanted if lang not in installed]:
            raise InvalidInput(
                f"no Tesseract data for {', '.join(missing)}; installed: {', '.join(sorted(installed))}"
            )

        await ctx.progress(5, "Preparing the image")
        source, scale = await asyncio.to_thread(
            _prepare, image.path, image.ref.mime, ctx.scratch_dir, int(cfg["min_side"]), int(cfg["max_scale"])
        )
        if ctx.cancelled.is_set():
            return RunSummary(message="cancelled", tool_version=version)

        await ctx.progress(15, f"Reading text ({languages})")
        out_base = ctx.scratch_dir / "ocr"
        env = tool_env(ctx.egress, home=str(ctx.scratch_dir), extra={"OMP_THREAD_LIMIT": "1"})
        argv = tesseract_argv(
            str(cfg["tesseract_bin"]),
            str(source.resolve()),
            str(out_base.resolve()),
            languages=languages,
            psm=psm,
        )
        result = await run_tool(ctx, argv, env=env, cwd=ctx.scratch_dir)
        if result.cancelled:
            return RunSummary(message="cancelled", tool_version=version)
        tsv = out_base.with_suffix(".tsv")
        if result.returncode != 0 or not tsv.exists():
            raise ParseError(f"tesseract failed: {result.stderr_tail.strip()[-300:]}")

        words = parse_tsv(tsv.read_text(encoding="utf-8", errors="replace"))
        lines = lines_of(words, scale=scale, min_confidence=min_conf)
        text = text_of(lines)
        mean = round(sum(line.confidence for line in lines) / len(lines), 1) if lines else None

        text_sha256: str | None = None
        if text:
            await ctx.progress(90, "Keeping the text as evidence")
            ref = await ctx.capture(
                (text + "\n").encode(),
                mime="text/plain",
                derived_from=inp.image_sha256,
                original_name=f"{inp.image_sha256[:12]}.ocr.txt",
                transform={
                    "op": "ocr",
                    "tool": "tesseract",
                    "tool_version": version,
                    "params": {
                        "languages": languages,
                        "psm": psm,
                        "min_confidence": min_conf,
                        "scale": scale,
                    },
                    "mean_confidence": mean,
                },
            )
            text_sha256 = ref.sha256
        await ctx.result(
            OcrText(
                image_sha256=inp.image_sha256,
                text_sha256=text_sha256,
                text=text,
                languages=wanted,
                lines=lines,
                mean_confidence=mean,
            )
        )
        await ctx.progress(100, "Done")
        found = f"{len(lines)} lines of text (mean confidence {mean})" if lines else "no text found"
        return RunSummary(message=found, results=1, evidence=1 if text_sha256 else 0, tool_version=version)

    async def installed_languages(self, ctx: RunContext) -> set[str]:
        if MediaOcr._installed is None:
            env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
            lines: list[str] = []

            async def collect(line: str) -> None:
                lines.append(line)

            result = await run_tool(
                ctx, [str(ctx.config["tesseract_bin"]), "--list-langs"], env=env, on_line=collect
            )
            installed = parse_languages("\n".join(lines))
            if result.cancelled or not installed:
                return installed  # not cached: ask again next time
            MediaOcr._installed = installed
        return MediaOcr._installed

    async def tool_version(self, ctx: RunContext) -> str:
        """e.g. "tesseract 5.3.0", cached per worker process (NFR-012)."""
        if MediaOcr._version is None:
            env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
            MediaOcr._version = await tool_version([str(ctx.config["tesseract_bin"]), "--version"], env=env)
        return MediaOcr._version

    async def healthcheck(self, ctx: RunContext) -> Health:
        try:
            version = await self.tool_version(ctx)
            langs = await self.installed_languages(ctx)
            return Health(ok=True, detail=f"{version} ({'+'.join(sorted(langs - {'osd'}))})")
        except (SourceUnavailable, Timeout, OSError) as exc:
            return Health(ok=False, detail=str(exc))


def _prepare(path: Path, mime: str, scratch: Path, min_side: int, max_scale: int) -> tuple[Path, int]:
    """The file to give Tesseract and the factor it was enlarged by. The evidence file itself is used
    when it needs no change; otherwise a PNG copy in scratch (never stored)."""
    try:
        with Image.open(path) as img:
            rotated = img.getexif().get(EXIF_ORIENTATION, 1) not in (1, None)
            scale = scale_for(img.width, img.height, min_side=min_side, max_scale=max_scale)
            if scale == 1 and mime in NATIVE and not rotated:
                return path, 1
            oriented = ImageOps.exif_transpose(img)
            out = oriented.convert("RGB") if oriented.mode not in ("RGB", "L") else oriented
            if scale > 1:
                out = out.resize((out.width * scale, out.height * scale), Image.Resampling.LANCZOS)
            target = scratch / "ocr_input.png"
            out.save(target)
            return target, scale
    except (UnidentifiedImageError, OSError, Image.DecompressionBombError) as exc:
        raise InvalidInput(f"can't read this image: {exc}") from exc
