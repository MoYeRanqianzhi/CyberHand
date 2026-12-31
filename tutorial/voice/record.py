"""Record the selected lines with the optional, isolated Manbo voice environment."""
from argparse import ArgumentParser
from pathlib import Path
import os
import random
import sys

from prepare import CODE, verify

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from course import BUILD, ENGLISH, LANG, LEXICON, TERMS, chapters, settings, spoken, take  # noqa: E402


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
            # Use the same two curated letter sounds in *both* languages.
            # The isolated letter also keeps its final stop in the model.
            options["language"] = "chinese"
            # Keep the vowels pitched by Manbo. A shorter predicted
            # duration preserves the release of the first H and avoids
            # speeding up the speaker's Chinese or English explanation.
            options["length_scale"] = .724
        wave, hz = model.synthesize(phrase, **options)
        samples = wave.reshape(-1)
        # The first frication of C and release of H are quieter than their
        # vowels. Keep both intact and fade just the outside of the margin.
        active = torch.nonzero(samples.abs() > .006 * samples.abs().max()).flatten()
        if not active.numel():
            raise ValueError("Missing sound in: " + phrase)
        cushion = round((.008 if letter else .019) * hz)
        a = max(0, int(active[0]) - cushion)
        b = int(active[-1]) + cushion + 1
        samples = samples[a:b].clone()
        n = min(len(samples) // 4, round(.005 * hz))
        ramp = torch.linspace(0., 1., n)
        samples[:n] *= ramp
        samples[-n:] *= ramp.flip(0)
        if waves:
            # Two 8ms margins plus this short gap give the second H
            # a fresh onset. A clause still has a longer breath.
            pause = .031 if previous and letter else .107
            waves.append(samples.new_zeros(round(pause * hz)))
        waves.append(samples)
        previous = letter
    return torch.cat(waves), hz


def lesson_frontend(pronunciations):
    """Attach the bilingual reading copy to the pinned BertVITS2pp frontend.

    The generated alignment has one group for a whole technical label.
    This keeps the contextual encoder from treating a command as ordinary
    prose, or predicting new phones when an acronym changes case. English
    sentences in the international edition retain their normal G2P path.
    """
    from tokenizer.gpt_sovits_tokenizer import GptSovitsTokenizer
    from tokenizer.gpt_sovits_tokenizer.schema import LanguageSegment, TextAlignment, TokenizedSegment
    from tokenizer.gpt_sovits_tokenizer.text import SYMBOL_TO_ID, cleaned_text_to_sequence

    class LessonText(GptSovitsTokenizer):
        def segment(self, text, language="auto", *, exclude_languages=()):
            if language in {"zh", "chinese"} and ENGLISH.search(text):
                spans = ENGLISH.split(text)
                return [LanguageSegment("term" if i % 2 else "zh", token.strip())
                        for i, token in enumerate(spans) if token.strip()]
            return super().segment(text, language, exclude_languages=exclude_languages)

        def _encode(self, segments, prepare_alignment):
            if not any(s.language == "term" for s in segments):
                return super()._encode(segments, prepare_alignment)
            symbols, words, languages, alignments = [], [], [], []
            for span in segments:
                if span.language == "term":
                    phones = TERMS[span.text].split()
                    if not phones or any(p not in SYMBOL_TO_ID for p in phones):
                        raise ValueError("Check pronunciation for " + span.text)
                    symbols.extend(phones)
                    words.append(span.text)
                    languages.append("en")
                    if prepare_alignment:
                        # Frontend._english_alignment distributes this count
                        # across the encoder's subwords for the label.
                        word = span.text.replace(" ", "")
                        alignments.append(TextAlignment("en", len(phones), word, [0, len(phones), 0]))
                else:
                    native = super()._encode([span], prepare_alignment)
                    symbols.extend(native.phone_symbols)
                    words.append(native.norm_text)
                    languages.extend(native.languages)
                    alignments.extend(native.alignments)
            return TokenizedSegment(cleaned_text_to_sequence(symbols), symbols, "".join(words),
                                    languages, alignments)

    return LessonText(fast_mode=True, pronunciations=pronunciations)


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
    model.frontend.frontend = lesson_frontend(model.frontend.frontend.pronunciations)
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
