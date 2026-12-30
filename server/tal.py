"""Tal till text i terminalen.

Transkriberingen sker i en whisper-server för sig (whisper.cpp, eller något annat som
svarar på /inference). Utan TUNNELO_STT_URL används webbläsarens egen taligenkänning.
"""
import json
import mimetypes
import os
import tempfile
import urllib.request
import uuid

from flask import request

from grund import app
from inloggning import inloggad

STT_URL = os.environ.get("TUNNELO_STT_URL", "").strip().rstrip("/")
STT_SPRAK = os.environ.get("TUNNELO_STT_SPRAK", "auto")

# Namnet Tunnelo uppger, för en server som delas av flera program.
STT_APP = os.environ.get("TUNNELO_STT_APP", "tunnelo")


# TUNNELO_STT_MODELLER ger ett val i terminalen: "namn=url|etikett,…". Namnet
# skickas med som fältet "model". whisper.cpp har bara en modell och ignorerar
# det, så där behövs en adress per modell. Adressen får utelämnas ("namn=|etikett").

def _las_stt_modeller():
    modeller = []
    for bit in os.environ.get("TUNNELO_STT_MODELLER", "").split(","):
        namn, _, resten = bit.partition("=")
        url, _, etikett = resten.partition("|")
        namn, url = namn.strip(), url.strip().rstrip("/") or STT_URL
        if namn and url:
            modeller.append({"namn": namn, "url": url, "etikett": etikett.strip() or namn})
    if not modeller and STT_URL:
        modeller = [{"namn": "whisper", "url": STT_URL, "etikett": "Whisper"}]
    return modeller


STT_MODELLER = _las_stt_modeller()

# Språken whisper kan. Servern tiger om den får ett den inte kan och svarar med sämre
# text, så de kontrolleras här.
STT_SPRAKNAMN = {
    "en": "english", "zh": "chinese", "de": "german", "es": "spanish",
    "ru": "russian", "ko": "korean", "fr": "french", "ja": "japanese",
    "pt": "portuguese", "tr": "turkish", "pl": "polish", "ca": "catalan",
    "nl": "dutch", "ar": "arabic", "sv": "swedish", "it": "italian",
    "id": "indonesian", "hi": "hindi", "fi": "finnish", "vi": "vietnamese",
    "he": "hebrew", "uk": "ukrainian", "el": "greek", "ms": "malay",
    "cs": "czech", "ro": "romanian", "da": "danish", "hu": "hungarian",
    "ta": "tamil", "no": "norwegian", "th": "thai", "ur": "urdu",
    "hr": "croatian", "bg": "bulgarian", "lt": "lithuanian", "la": "latin",
    "mi": "maori", "ml": "malayalam", "cy": "welsh", "sk": "slovak",
    "te": "telugu", "fa": "persian", "lv": "latvian", "bn": "bengali",
    "sr": "serbian", "az": "azerbaijani", "sl": "slovenian", "kn": "kannada",
    "et": "estonian", "mk": "macedonian", "br": "breton", "eu": "basque",
    "is": "icelandic", "hy": "armenian", "ne": "nepali", "mn": "mongolian",
    "bs": "bosnian", "kk": "kazakh", "sq": "albanian", "sw": "swahili",
    "gl": "galician", "mr": "marathi", "pa": "punjabi", "si": "sinhala",
    "km": "khmer", "sn": "shona", "yo": "yoruba", "so": "somali",
    "af": "afrikaans", "oc": "occitan", "ka": "georgian", "be": "belarusian",
    "tg": "tajik", "sd": "sindhi", "gu": "gujarati", "am": "amharic",
    "yi": "yiddish", "lo": "lao", "uz": "uzbek", "fo": "faroese",
    "ht": "haitian creole", "ps": "pashto", "tk": "turkmen", "nn": "nynorsk",
    "mt": "maltese", "sa": "sanskrit", "lb": "luxembourgish", "my": "myanmar",
    "bo": "tibetan", "tl": "tagalog", "mg": "malagasy", "as": "assamese",
    "tt": "tatar", "haw": "hawaiian", "ln": "lingala", "ha": "hausa",
    "ba": "bashkir", "jw": "javanese", "su": "sundanese", "yue": "cantonese",
}


def _stt_modell(modellnamn):
    """Modellen med det namnet, eller None. Utan namn den första."""
    if not modellnamn:
        return STT_MODELLER[0]
    for m in STT_MODELLER:
        if m["namn"] == modellnamn:
            return m
    return None


def _transkribera(sokvag, url, sprak=None, modell=None):
    """Skicka ljudfilen till whisper-servern och returnera texten."""
    grans = f"----tunnelo{uuid.uuid4().hex}"
    with open(sokvag, "rb") as f:
        ljud = f.read()

    delar = []
    falt = [("language", sprak or STT_SPRAK), ("response_format", "json"),
            ("app", STT_APP)]
    if modell:
        falt.append(("model", modell))
    for namn, varde in falt:
        delar.append(
            f"--{grans}\r\nContent-Disposition: form-data; name=\"{namn}\"\r\n\r\n{varde}\r\n"
            .encode()
        )
    mim = mimetypes.guess_type(sokvag)[0] or "application/octet-stream"
    delar.append(
        f"--{grans}\r\nContent-Disposition: form-data; name=\"file\"; "
        f"filename=\"{os.path.basename(sokvag)}\"\r\n"
        f"Content-Type: {mim}\r\n\r\n".encode()
    )
    kropp = b"".join(delar) + ljud + f"\r\n--{grans}--\r\n".encode()

    req = urllib.request.Request(f"{url}/inference", data=kropp, method="POST")
    req.add_header("Content-Type", f"multipart/form-data; boundary={grans}")
    # Väl tilltaget: servern kan ha kö, eller behöva ladda modellen först.
    with urllib.request.urlopen(req, timeout=300) as r:
        return json.loads(r.read()).get("text", "").strip()


@app.route("/stt/val")
def stt_val():
    """Modellerna och språken i terminalens meny. Tom lista om tal är avstängt."""
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    if not STT_MODELLER:
        return {"modeller": []}
    return {
        "modeller": [{"namn": m["namn"], "etikett": m["etikett"]} for m in STT_MODELLER],
        "sprak": [{"kod": k, "namn": n} for k, n in sorted(
            STT_SPRAKNAMN.items(), key=lambda p: p[1])],
        "standard": {"modell": STT_MODELLER[0]["namn"], "sprak": STT_SPRAK},
    }


@app.route("/stt", methods=["POST"])
def stt():
    """Ljudinspelning in, text ut."""
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    if not STT_MODELLER:
        return {"fel": "ingen talmodell är inställd på servern"}, 404
    fil = request.files.get("ljud")
    if not fil:
        return {"fel": "ingen ljudfil"}, 400

    sprak = (request.form.get("sprak") or STT_SPRAK).strip().lower()
    if sprak != "auto" and sprak not in STT_SPRAKNAMN:
        return {"fel": f"okänt språk: {sprak}"}, 400

    modell = (request.form.get("modell") or "").strip()
    vald = _stt_modell(modell)
    if vald is None:
        return {"fel": f"okänd modell: {modell}"}, 400

    with tempfile.NamedTemporaryFile(suffix=".webm", delete=True) as tmp:
        fil.save(tmp.name)
        try:
            text = _transkribera(tmp.name, url=vald["url"], sprak=sprak,
                                 modell=vald["namn"])
        except Exception as e:
            return {"fel": f"tal-till-text misslyckades: {e}"}, 500
    # Med modell och språk, så att det syns vad som faktiskt användes.
    return {"text": text, "modell": modell or STT_MODELLER[0]["namn"], "sprak": sprak}
