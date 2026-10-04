"""media_ocr (M1.3, MV-016): the text in a case image, as derived evidence.

The image is turned upright (EXIF orientation) and flattened to RGB in a scratch PNG; the evidence file
itself is never touched (05 §1 rule 2). Tesseract reads that copy in the chosen languages. When the
text it finds is small (or it finds none), a 2x copy is read too and the reading with more confident
words wins: enlarging helps small print but can break large text. The cleaned text is captured as a
text item derived from the image, and an `OcrText` result carries it with per-line boxes and confidence.
"""

from __future__ import annotations

import asyncio
import statistics
from dataclasses import dataclass
from pathlib import Path
from typing import Annotated, ClassVar

from PIL import Image, ImageOps
from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, Health, RunContext, RunSummary, load_meta
from heimdall.adapters.media_ocr.parse import OcrLine, clean_text, parse_languages, parse_tsv, tesseract_argv
from heimdall.adapters.tool_kit import run_tool, tool_version
from heimdall.core.egress import tool_env
from heimdall.core.errors import InvalidInput, ParseError, SourceUnavailable, Timeout

Language = Annotated[str, Field(pattern=r"^[a-z]{3}(_[a-z]+)?$")]  # Tesseract codes: eng, rus, chi_sim


class OcrInput(BaseModel):
    evidence_sha256: str = Field(
        pattern=r"^[0-9a-f]{64}$", title="Image", description="An image in this case"
    )
    languages: list[Language] | None = Field(
        default=None,
        min_length=1,
        max_length=8,
        title="Languages",
        description="Tesseract codes, e.g. eng, rus, ara",
    )


class OcrText(BaseModel):
    evidence_sha256: str
    text_sha256: str | None  # the derived text item; None when no text was found
    text: str
    languages: list[str]
    mean_confidence: float | None
    lines: list[OcrLine]


@dataclass(frozen=True)
class _Reading:
    scale: float
    text: str
    lines: list[OcrLine]

    @property
    def words(self) -> int:
        return sum(len(line.text.split()) for line in self.lines)

    @property
    def weight(self) -> float:
        """Sum of word confidences: more words read well is better."""
        return sum(line.confidence * len(line.text.split()) for line in self.lines)

    @property
    def mean_confidence(self) -> float | None:
        return round(self.weight / self.words, 1) if self.words else None

    @property
    def median_height(self) -> float:
        return statistics.median(line.box[3] for line in self.lines) if self.lines else 0.0


class MediaOcr(Adapter):
    meta = load_meta(__file__)
    Input = OcrInput
    Result = OcrText
    _version: ClassVar[str | None] = None
    _languages: ClassVar[set[str] | None] = None

    async def run(self, ctx: RunContext, inp: OcrInput) -> RunSummary:
        cfg = ctx.config
        languages = inp.languages or [str(x) for x in cfg["languages"]]
        item = await ctx.read_evidence(inp.evidence_sha256)
        if item is None:
            raise InvalidInput(f"no evidence {inp.evidence_sha256[:12]}… in this case")
        if not item.ref.mime.startswith("image/"):
            raise InvalidInput(f"evidence {inp.evidence_sha256[:12]}… is {item.ref.mime}, not an image")
        version = await self.tool_version(ctx)
        missing = sorted(set(languages) - await self.installed_languages(ctx))
        if missing:
            raise InvalidInput(f"languages not installed: {', '.join(missing)}")

        await ctx.progress(5, f"Reading text ({'+'.join(languages)})")
        best = await self._read(ctx, item.path, languages, 1.0)
        if best is None:
            return RunSummary(message="cancelled", tool_version=version)
        if not best.lines or best.median_height < int(cfg["small_text_px"]):
            await ctx.progress(50, "Small or no text found; reading an enlarged copy")
            enlarged = await self._read(ctx, item.path, languages, 2.0)
            if enlarged is None:
                return RunSummary(message="cancelled", tool_version=version)
            if enlarged.weight > best.weight:
                best = enlarged

        text_sha: str | None = None
        if best.text:
            ref = await ctx.capture(
                best.text.encode() + b"\n",
                mime="text/plain",
                derived_from=inp.evidence_sha256,
                original_name=f"ocr_{inp.evidence_sha256[:12]}.txt",
                transform={
                    "op": "ocr",
                    "tool": "tesseract",
                    "tool_version": version,
                    "params": {"languages": languages, "psm": int(cfg["psm"]), "scale": best.scale},
                },
            )
            text_sha = ref.sha256
        await ctx.result(
            OcrText(
                evidence_sha256=inp.evidence_sha256,
                text_sha256=text_sha,
                text=best.text,
                languages=languages,
                mean_confidence=best.mean_confidence,
                lines=best.lines,
            )
        )
        return RunSummary(
            message=f"{len(best.lines)} lines of text" if best.text else "no text found",
            results=1,
            evidence=1 if best.text else 0,
            tool_version=version,
        )

    async def _read(self, ctx: RunContext, src: Path, languages: list[str], scale: float) -> _Reading | None:
        cfg = ctx.config
        name = f"ocr_{scale:g}x"
        work = ctx.scratch_dir / f"{name}.png"
        await _prepare(src, work, scale, int(cfg["max_pixels"]))
        out_base = ctx.scratch_dir / name
        env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
        argv = tesseract_argv(str(cfg["tesseract_bin"]), str(work), str(out_base), languages, int(cfg["psm"]))
        result = await run_tool(ctx, argv, env=env)
        if result.cancelled:
            return None
        txt, tsv = out_base.with_suffix(".txt"), out_base.with_suffix(".tsv")
        if result.returncode != 0 or not txt.exists() or not tsv.exists():
            raise ParseError(f"Tesseract failed: {result.stderr_tail.strip()[-300:]}")
        return _Reading(
            scale=scale,
            text=clean_text(txt.read_text(errors="replace")),
            lines=parse_tsv(tsv.read_text(errors="replace"), scale),
        )

    async def tool_version(self, ctx: RunContext) -> str:
        """e.g. "tesseract 5.3.0", cached per worker process (NFR-012)."""
        if MediaOcr._version is None:
            env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
            MediaOcr._version = (
                await tool_version([str(ctx.config["tesseract_bin"]), "--version"], env=env)
            ).strip()
        return MediaOcr._version

    async def installed_languages(self, ctx: RunContext) -> set[str]:
        if MediaOcr._languages is None:
            env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
            result = await run_tool(
                ctx, [str(ctx.config["tesseract_bin"]), "--list-langs"], env=env, collect_stdout=True
            )
            if result.returncode != 0:
                raise SourceUnavailable(f"tesseract --list-langs failed: {result.stderr_tail.strip()[-200:]}")
            MediaOcr._languages = parse_languages(result.stdout)
        return MediaOcr._languages

    async def healthcheck(self, ctx: RunContext) -> Health:
        try:
            version = await self.tool_version(ctx)
            missing = sorted({str(x) for x in ctx.config["languages"]} - await self.installed_languages(ctx))
        except (SourceUnavailable, Timeout, OSError) as exc:
            return Health(ok=False, detail=str(exc))
        if missing:
            return Health(
                ok=False, detail=f"{version}; default languages not installed: {', '.join(missing)}"
            )
        return Health(ok=True, detail=version)


async def _prepare(src: Path, dst: Path, scale: float, max_pixels: int) -> None:
    """Upright RGB PNG copy for Tesseract, enlarged by `scale`."""

    def work() -> None:
        with Image.open(src) as img:
            if img.width * img.height > max_pixels:
                raise InvalidInput(f"image is {img.width}x{img.height}, larger than OCR allows")
            upright = ImageOps.exif_transpose(img)
            if upright.mode in ("RGBA", "LA", "P"):
                rgba = upright.convert("RGBA")
                flat = Image.new("RGB", rgba.size, (255, 255, 255))
                flat.paste(rgba, mask=rgba.getchannel("A"))
                upright = flat
            elif upright.mode != "RGB":
                upright = upright.convert("RGB")
            if scale != 1.0:
                size = (int(upright.width * scale), int(upright.height * scale))
                upright = upright.resize(size, Image.Resampling.LANCZOS)
            upright.save(dst, "PNG")

    try:
        await asyncio.to_thread(work)
    except (OSError, Image.DecompressionBombError, SyntaxError) as exc:
        raise InvalidInput(f"the image can't be decoded: {exc}") from exc
