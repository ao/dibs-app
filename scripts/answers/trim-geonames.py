"""Trim GeoNames' cities15000 to the subset Dibs bundles for `src-tauri/src/answers/geo.rs`.

    curl -O https://download.geonames.org/export/dump/cities15000.zip && unzip cities15000.zip
    curl -O https://download.geonames.org/export/dump/countryInfo.txt
    curl -O https://download.geonames.org/export/dump/admin1CodesASCII.txt
    python3 -I scripts/answers/trim-geonames.py cities15000.txt countryInfo.txt \
        admin1CodesASCII.txt src-tauri/src/answers/data

GeoNames is CC BY 4.0 (https://www.geonames.org/, https://creativecommons.org/licenses/by/4.0/);
the credit is in the About panel and in `data/NOTICE`.

A city is kept when its population is at least MIN_POPULATION, or it is a national capital
(PPLC), or the seat of a first-order division (PPLA) — so Juneau and Canberra are in although they
are small. Neighbourhoods (PPLX: "Paris 15 Vaugirard", "East New York") and places that no longer
exist (PPLH, PPLQ, PPLW) are not: none of them is what "weather in <city>" means.

Writes four tab-separated files. cities.tsv is sorted by population, largest first, so a lookup
that keeps the first match keeps the most populous city of that name — "Paris" is Paris, France,
and "Portland" is Portland, Oregon.

  cities.tsv     name, ascii name (empty when equal), country, admin1 code, lat, lon, zone index
  zones.txt      the IANA zone names the zone index counts into, one per line
  countries.tsv  ISO 3166 alpha-2, name, capital
  admin1.tsv     country.admin1 code, name — only the divisions an included city is in

Coordinates are rounded to two decimals, about a kilometre: enough for a forecast and a time zone,
and the precision a weather request carries off the Mac.
"""
import os
import sys

MIN_POPULATION = 50_000
DROPPED_FEATURES = ("PPLX", "PPLH", "PPLQ", "PPLW")


def main(cities_path, countries_path, admin1_path, out_dir):
    rows = []
    with open(cities_path, encoding="utf-8") as f:
        for line in f:
            p = line.rstrip("\n").split("\t")
            name, ascii_name, lat, lon = p[1], p[2], p[4], p[5]
            fcode, cc, admin1, pop, tz = p[7], p[8], p[10], int(p[14] or 0), p[17]
            if not tz or not name or "\t" in name or fcode in DROPPED_FEATURES:
                continue
            if pop >= MIN_POPULATION or fcode in ("PPLC", "PPLA"):
                rows.append((pop, name, ascii_name, cc, admin1, round(float(lat), 2), round(float(lon), 2), tz))

    rows.sort(key=lambda r: (-r[0], r[1]))
    zones = sorted({r[7] for r in rows})
    zone_index = {z: i for i, z in enumerate(zones)}

    with open(os.path.join(out_dir, "zones.txt"), "w", encoding="utf-8", newline="\n") as out:
        out.write("".join(z + "\n" for z in zones))

    used_admin1 = set()
    with open(os.path.join(out_dir, "cities.tsv"), "w", encoding="utf-8", newline="\n") as out:
        for _, name, ascii_name, cc, admin1, lat, lon, tz in rows:
            used_admin1.add(f"{cc}.{admin1}")
            alt = "" if ascii_name == name else ascii_name
            out.write(f"{name}\t{alt}\t{cc}\t{admin1}\t{lat:.2f}\t{lon:.2f}\t{zone_index[tz]}\n")

    with open(countries_path, encoding="utf-8") as f, open(
        os.path.join(out_dir, "countries.tsv"), "w", encoding="utf-8", newline="\n"
    ) as out:
        for line in f:
            if line.startswith("#"):
                continue
            p = line.rstrip("\n").split("\t")
            if len(p) >= 6 and p[0]:
                out.write(f"{p[0]}\t{p[4]}\t{p[5]}\n")

    with open(admin1_path, encoding="utf-8") as f, open(
        os.path.join(out_dir, "admin1.tsv"), "w", encoding="utf-8", newline="\n"
    ) as out:
        for line in f:
            p = line.rstrip("\n").split("\t")
            if p[0] in used_admin1:
                out.write(f"{p[0]}\t{p[1]}\n")

    print(f"{len(rows)} cities, {len(zones)} zones")


if __name__ == "__main__":
    main(*sys.argv[1:5])
