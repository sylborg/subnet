#!/usr/bin/env python3
"""Génère la bibliothèque de test multi-instances pour Subnet (issue #2 / A2).

Produit des petits fichiers MP3 (ondes sinusoïdales, ~2 s) taggés ID3v2.4,
couvrant volontairement les cas limites de la réconciliation de l'index :

- **doublons inter-membres** : mêmes morceaux (mêmes MBID) servis par plusieurs
  membres (`shared/` est monté dans navidrome-1 ET navidrome-2 ; un morceau de
  `gonic/` partage le MBID d'un morceau de `shared/`) ;
- **MBID absent** : morceaux sans tag `MusicBrainz Track Id` (fallback
  heuristique titre/artiste/album) ;
- **métadonnées incohérentes** : même MBID mais artiste/titre différents selon
  les membres, et mêmes métadonnées sans MBID sur deux membres.

Dépendances : ffmpeg + python3 (stdlib uniquement, le tagueur ID3 est écrit à
la main). Reproductible : fréquences, MBID et métadonnées sont fixes.

Usage : python3 gen_library.py --out library
"""

import argparse
import shutil
import subprocess
import sys
from pathlib import Path

# ---------------------------------------------------------------------------
# Tagueur ID3v2.4 minimal (stdlib) : frames texte + TXXX (MusicBrainz).
# ---------------------------------------------------------------------------


def _syncsafe(n: int) -> bytes:
    return bytes([(n >> 21) & 0x7F, (n >> 14) & 0x7F, (n >> 7) & 0x7F, n & 0x7F])


def _frame(frame_id: str, payload: bytes) -> bytes:
    # ID3v2.4 : la taille de frame est syncsafe.
    return frame_id.encode("ascii") + _syncsafe(len(payload)) + b"\x00\x00" + payload


def _text_frame(frame_id: str, text: str) -> bytes:
    return _frame(frame_id, b"\x03" + text.encode("utf-8"))  # 3 = UTF-8


def _txxx(description: str, value: str) -> bytes:
    return _frame("TXXX", b"\x03" + description.encode("utf-8") + b"\x00" + value.encode("utf-8"))


def id3v2_block(frames: list[bytes]) -> bytes:
    body = b"".join(frames) + b"\x00" * 1024  # padding
    return b"ID3" + bytes([4, 0, 0]) + _syncsafe(len(body)) + body


def write_tags(mp3: Path, *, title: str, artist: str, album: str, album_artist: str,
               track: int, year: str, mbid_track: str | None, mbid_artist: str | None,
               mbid_album: str | None) -> None:
    frames = [
        _text_frame("TIT2", title),
        _text_frame("TPE1", artist),
        _text_frame("TPE2", album_artist),
        _text_frame("TALB", album),
        _text_frame("TRCK", str(track)),
        _text_frame("TDRC", year),
        _text_frame("TCON", "Test"),
    ]
    if mbid_track:
        frames.append(_txxx("MusicBrainz Track Id", mbid_track))
    if mbid_artist:
        frames.append(_txxx("MusicBrainz Artist Id", mbid_artist))
    if mbid_album:
        frames.append(_txxx("MusicBrainz Album Id", mbid_album))
    data = mp3.read_bytes()
    mp3.write_bytes(id3v2_block(frames) + data)


# ---------------------------------------------------------------------------
# Génération audio (ffmpeg) : sine deterministic, mono 64 kbit/s, 2 s.
# ---------------------------------------------------------------------------


def make_mp3(path: Path, freq: int) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp.mp3")
    subprocess.run(
        [
            "ffmpeg", "-y", "-v", "error",
            "-f", "lavfi", "-i", f"sine=frequency={freq}:duration=2:sample_rate=44100",
            "-ac", "1", "-codec:a", "libmp3lame", "-b:a", "64k",
            # pas de métadonnées à la source : le bloc ID3 est posé par write_tags
            "-map_metadata", "-1", "-write_id3v2", "0", "-write_id3v1", "0",
            "-fflags", "+bitexact",
            str(tmp),
        ],
        check=True,
    )
    tmp.rename(path)


# ---------------------------------------------------------------------------
# Scénarios de la bibliothèque de test.
# ---------------------------------------------------------------------------

# MBID fictifs mais syntaxiquement valides (UUID), fixes pour la reproductibilité.
MBID_SONG_A = "11111111-1111-4111-8111-111111111111"
MBID_SONG_B = "22222222-2222-4222-8222-222222222222"
MBID_SONG_C = "33333333-3333-4333-8333-333333333333"
MBID_CONFLICT = "44444444-4444-4444-8444-444444444444"  # même MBID, métad incohérentes
MBID_ARTIST_SHARED = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
MBID_ARTIST_ND1 = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"
MBID_ARTIST_ND2 = "cccccccc-cccc-4ccc-8ccc-cccccccccccc"
MBID_ARTIST_GONIC = "dddddddd-dddd-4ddd-8ddd-dddddddddddd"
MBID_ALBUM_SHARED = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee"

# (dossier, nom de fichier, fréquence, métadonnées)
# Chaque entrée = un morceau ; `mbid_track=None` = cas limite "MBID absent".
TRACKS: list[tuple[str, str, int, dict]] = [
    # --- shared/ : monté dans navidrome-1 ET navidrome-2 → doublons nd1↔nd2 ---
    ("shared/Shared Artist/Shared Album", "01 - Common Song A.mp3", 440, dict(
        title="Common Song A", artist="Shared Artist", album="Shared Album",
        album_artist="Shared Artist", track=1, year="2026",
        mbid_track=MBID_SONG_A, mbid_artist=MBID_ARTIST_SHARED, mbid_album=MBID_ALBUM_SHARED)),
    ("shared/Shared Artist/Shared Album", "02 - Common Song B.mp3", 494, dict(
        title="Common Song B", artist="Shared Artist", album="Shared Album",
        album_artist="Shared Artist", track=2, year="2026",
        mbid_track=MBID_SONG_B, mbid_artist=MBID_ARTIST_SHARED, mbid_album=MBID_ALBUM_SHARED)),
    ("shared/Shared Artist/Shared Album", "03 - Common Song C.mp3", 554, dict(
        title="Common Song C", artist="Shared Artist", album="Shared Album",
        album_artist="Shared Artist", track=3, year="2026",
        mbid_track=MBID_SONG_C, mbid_artist=MBID_ARTIST_SHARED, mbid_album=MBID_ALBUM_SHARED)),
    # --- nd1/ : spécifique navidrome-1 ---
    ("nd1/ND1 Artist/ND1 Album", "01 - No MBID Song.mp3", 330, dict(
        title="No MBID Song", artist="ND1 Artist", album="ND1 Album",
        album_artist="ND1 Artist", track=1, year="2026",
        mbid_track=None, mbid_artist=MBID_ARTIST_ND1, mbid_album=None)),  # MBID absent
    ("nd1/ND1 Artist/ND1 Album", "02 - Conflicting Title.mp3", 370, dict(
        title="Conflicting Title", artist="ND1 Artist", album="ND1 Album",
        album_artist="ND1 Artist", track=2, year="2026",
        mbid_track=MBID_CONFLICT, mbid_artist=MBID_ARTIST_ND1, mbid_album=None)),  # MBID en conflit avec nd2/gonic
    # --- nd2/ : spécifique navidrome-2 ---
    ("nd2/ND2 Artist/ND2 Album", "01 - No MBID Song.mp3", 392, dict(
        title="No MBID Song", artist="ND2 Artist", album="ND2 Album",
        album_artist="ND2 Artist", track=1, year="2026",
        mbid_track=None, mbid_artist=MBID_ARTIST_ND2, mbid_album=None)),  # même titre/artiste que gonic, sans MBID
    ("nd2/ND2 Artist/ND2 Album", "02 - Conflicting Title.mp3", 415, dict(
        title="Conflicting Title", artist="ND2 Artist", album="ND2 Album",
        album_artist="ND2 Artist", track=2, year="2025",
        mbid_track=MBID_CONFLICT, mbid_artist=MBID_ARTIST_ND2, mbid_album=None)),  # même MBID que nd1, métad incohérentes
    # --- gonic/ : bibliothèque gonic ---
    ("gonic/Shared Artist/Shared Album", "01 - Common Song A.mp3", 440, dict(
        title="Common Song A", artist="Shared Artist", album="Shared Album",
        album_artist="Shared Artist", track=1, year="2026",
        mbid_track=MBID_SONG_A, mbid_artist=MBID_ARTIST_SHARED, mbid_album=MBID_ALBUM_SHARED)),  # doublon nd↔gonic
    ("gonic/ND2 Artist/Gonic Album", "02 - No MBID Song.mp3", 440, dict(
        title="No MBID Song", artist="ND2 Artist", album="Gonic Album",
        album_artist="ND2 Artist", track=2, year="2026",
        mbid_track=None, mbid_artist=MBID_ARTIST_ND2, mbid_album=None)),  # fallback heuristique cross-membre (album différent)
    ("gonic/Gonic Artist/Gonic Album", "03 - Conflicting Title.mp3", 466, dict(
        title="Conflicting Title (gonic remix tag)", artist="Gonic Artist", album="Gonic Album",
        album_artist="Gonic Artist", track=3, year="2024",
        mbid_track=MBID_CONFLICT, mbid_artist=MBID_ARTIST_GONIC, mbid_album=None)),  # même MBID, titre/artiste incohérents
]


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--out", default="library", help="répertoire de sortie (défaut: library)")
    args = ap.parse_args()
    out = Path(args.out)
    # Sécurité (S8707) : --out est un argument CLI — refuser toute remontée
    # de répertoire ("..") pour éviter un path traversal lors de l'écriture
    # des MP3 de test.
    if ".." in out.parts:
        print(f"--out refusé: '..' interdit dans le chemin: {out}", file=sys.stderr)
        return 2
    out = out.resolve()

    if shutil.which("ffmpeg") is None:
        print("ffmpeg est requis pour générer les MP3 de test", file=sys.stderr)
        return 1

    for rel_dir, name, freq, meta in TRACKS:
        path = out / rel_dir / name
        make_mp3(path, freq)
        write_tags(path, **meta)
        mbid = meta["mbid_track"] or "(absent)"
        print(f"  {path}  MBID={mbid}  title={meta['title']!r} artist={meta['artist']!r}")

    count = len(list(out.rglob("*.mp3")))
    print(f"OK: {count} morceaux générés dans {out}/")
    return 0


if __name__ == "__main__":
    sys.exit(main())
