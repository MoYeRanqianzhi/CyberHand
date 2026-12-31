"""Record the selected lines with the optional, isolated Manbo voice environment."""
from argparse import ArgumentParser
from pathlib import Path
import os
import random
import re
import sys

from prepare import CODE, verify

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from course import BUILD, LANG, LEXICON, chapters, settings, spoken, take  # noqa: E402


def spell(model, text, opts):
    """Keep a distinct vowel and final consonant for each command letter.

    The voice can collapse two H sounds into one when it predicts the
    sentence as a whole. Record the letters independently. Punctuation
    alone has no reliable control over the silence the model generates.
    Each part uses the same voice and the same deterministic random stream.
    """
    import torch
    waves = []
    previous = False
    for portion in text.split("|"):
        phrase = portion.strip()
        letter = phrase in ("C.", "H.")
        options = dict(opts)
        if letter:
            options["language"] = "english"
            options["length_scale"] = 1.065
        wave, hz = model.synthesize(phrase, **options)
        samples = wave.reshape(-1)
        # The first frication of C and release of H are quieter than their
        # vowels. Keep both intact and fade just the outside of the margin.
        active = torch.nonzero(samples.abs() > .006 * samples.abs().max()).flatten()
        if not active.numel():
            raise ValueError("Missing sound in: " + phrase)
        cushion = round(.026 * hz)
        a = max(0, int(active[0]) - cushion)
        b = int(active[-1]) + cushion + 1
        samples = samples[a:b].clone()
        n = min(len(samples) // 4, round(.005 * hz))
        ramp = torch.linspace(0., 1., n)
        samples[:n] *= ramp
        samples[-n:] *= ramp.flip(0)
        if waves:
            pause = .098 if previous and letter else .182
            waves.append(samples.new_zeros(round(pause * hz)))
        waves.append(samples)
        previous = letter
    return torch.cat(waves), hz


def record(args):
    pending = [(b, language, take(b, language)) for chapter in chapters(args.chapter)
               for b in chapter["beats"] for language in args.lang
               if not args.line or b["id"] in args.line]
    if not pending:
        raise ValueError("No matching cue")
    pending = [p for p in pending if not p[2].exists()]
    if not pending:
        print("Takes are up to date.")
        return
    verify()
    cache = BUILD / "voice-cache"
    cache.mkdir(exist_ok=True)
    os.environ.update(HF_HUB_OFFLINE="1", HF_HOME=str(cache), TOKENIZERS_PARALLELISM="false",
                      NUMBA_CACHE_DIR=str(cache), TEMP=str(cache), TMP=str(cache), TMPDIR=str(cache),
                      NLTK_DATA=str(CODE / "tokenizer/gpt_sovits_tokenizer/resources/nltk_data"))
    sys.path.insert(0, str(CODE))
    # Loading the multilingual text encoder costs more than a single line.
    # Hold one instance for the whole session and save each take atomically.
    import numpy as np
    import soundfile as sf
    import torch
    from wrappers import BertVITS2ppInference
    torch.set_num_threads(4)
    model = BertVITS2ppInference(CODE / "outputs/曼波.pt", dictionary_path=LEXICON,
                                bert_model_path=CODE / "pretrained/ModernBERT-CJE-large")
    # A forced Chinese pass in upstream fast mode can silently discard
    # Latin words. Split the *reading copy* into explicit language spans,
    # so the model hears both "Go" and the syllables either side of it.
    # This needs no probabilistic language detector or extra model.
    from tokenizer.gpt_sovits_tokenizer import GptSovitsTokenizer
    from tokenizer.gpt_sovits_tokenizer.schema import LanguageSegment

    class LessonText(GptSovitsTokenizer):
        def segment(self, text, language="auto", *, exclude_languages=()):
            if language in {"zh", "chinese"} and re.search("[a-zA-Z]", text):
                words = r"([a-zA-Z]+(?:[ '-][a-zA-Z]+)*)"
                spans = re.split(words, text)
                return [LanguageSegment("en" if i % 2 else "zh", token.strip())
                        for i, token in enumerate(spans) if token.strip()]
            return super().segment(text, language, exclude_languages=exclude_languages)

    model.frontend.frontend = LessonText(fast_mode=True,
                                        pronunciations=model.frontend.frontend.pronunciations)
    print(model.device, model.speakers, len(pending), "takes", flush=True)
    for i, (beat, lang, target) in enumerate(pending):
        target.parent.mkdir(exist_ok=True, parents=True)
        opts = settings(beat, lang)
        seed = opts.pop("seed")
        random.seed(seed)
        np.random.seed(seed)
        torch.manual_seed(seed)
        with torch.inference_mode():
            text = spoken(beat, lang)
            if "|" in text:
                wave, hz = spell(model, text, opts)
            else:
                wave, hz = model.synthesize(text, **opts)
        pcm = wave.detach().cpu().numpy().squeeze()
        if pcm.ndim != 1 or not np.isfinite(pcm).all() or np.max(abs(pcm)) < .01:
            raise ValueError(f"Check {target.name}")
        pcm = pcm / max(1., np.max(abs(pcm)) / .97)
        temp = target.with_suffix(".partial")
        sf.write(temp, pcm, hz, format="FLAC", subtype="PCM_24")
        temp.replace(target)
        print(f"{i+1:03}/{len(pending):03} {lang} {beat['id']:<23} {len(pcm)/hz:5.2f}s", flush=True)


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--lang", nargs="+", choices=LANG, default=list(LANG))
    parser.add_argument("--chapter", nargs="+")
    parser.add_argument("--line", nargs="+")
    record(parser.parse_args())
