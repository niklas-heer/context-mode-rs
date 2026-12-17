"""Nightly import of tide gauge readings."""

import csv
from collections import OrderedDict
from pathlib import Path


class StationCache:
    """Keeps the most recently used stations in memory and evicts the oldest one."""

    def __init__(self, loader, max_stations=256):
        self._loader = loader
        self._max = max_stations
        self._items = OrderedDict()

    def get(self, station_id):
        if station_id in self._items:
            self._items.move_to_end(station_id)
            return self._items[station_id]
        station = self._items[station_id] = self._loader(station_id)
        if len(self._items) > self._max:
            self._items.popitem(last=False)
        return station


def import_readings(path: Path, cache: StationCache):
    with path.open(newline="", encoding="utf-8") as handle:
        for row in csv.DictReader(handle, delimiter=";"):
            station = cache.get(row["gauge"])
            yield station, float(row["level_cm"].replace(",", "."))
