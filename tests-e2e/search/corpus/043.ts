import { useEffect, useRef, useState } from "react";
import { searchVenues, type Venue } from "../api/venues";

/** Waits until the person stops typing and drops replies that arrive too late. */
export function useDebouncedVenues(term: string, delayMs = 250): Venue[] {
  const [venues, setVenues] = useState<Venue[]>([]);
  const latest = useRef(0);

  useEffect(() => {
    const ticket = ++latest.current;
    const controller = new AbortController();
    const timer = setTimeout(async () => {
      const found = await searchVenues(term, controller.signal);
      if (ticket === latest.current) setVenues(found);
    }, delayMs);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [term, delayMs]);

  return venues;
}
