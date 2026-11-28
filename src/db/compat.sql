-- SQLite's functions, as far as this project's SQL uses them, for a Postgres database: the SQL then reads the same
-- on both. Times are UTC text ('YYYY-MM-DD HH:MM:SS'), as SQLite gives them.
-- A time as SQLite reads one: 'YYYY-MM-DD', with ' HH:MM', ':SS' and a zone if they are there. Anything else is
-- NULL, where Postgres would raise an error (or read 'tomorrow').
CREATE OR REPLACE FUNCTION hc_time(t text) RETURNS timestamptz LANGUAGE plpgsql STABLE AS $$
BEGIN
  IF t !~ '^\d{4}-\d\d-\d\d([ T]\d\d:\d\d(:\d\d(\.\d+)?)?)?(Z|[+-]\d\d:\d\d)?$' THEN RETURN NULL; END IF;
  RETURN (t || CASE WHEN t ~ '(Z|[+-]\d\d:\d\d)$' THEN '' ELSE ' UTC' END)::timestamptz;
EXCEPTION WHEN others THEN RETURN NULL;
END $$;
CREATE OR REPLACE FUNCTION datetime(t text) RETURNS text LANGUAGE sql VOLATILE AS $$
  SELECT to_char((CASE WHEN t = 'now' THEN clock_timestamp() ELSE hc_time(t) END) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') $$;
CREATE OR REPLACE FUNCTION datetime(t text, modifier text) RETURNS text LANGUAGE sql VOLATILE AS $$
  SELECT to_char(((CASE WHEN t = 'now' THEN clock_timestamp() ELSE hc_time(t) END) + modifier::interval) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') $$;
-- Seconds since 1970: now, or of a time. And such a count read as a time, which is what the 'unixepoch'
-- modifier asks for (the one modifier that comes with a number, so these take no other).
CREATE OR REPLACE FUNCTION unixepoch() RETURNS bigint LANGUAGE sql VOLATILE AS $$
  SELECT floor(extract(epoch FROM clock_timestamp()))::bigint $$;
CREATE OR REPLACE FUNCTION unixepoch(t text) RETURNS bigint LANGUAGE sql VOLATILE AS $$
  SELECT floor(extract(epoch FROM CASE WHEN t = 'now' THEN clock_timestamp() ELSE hc_time(t) END))::bigint $$;
CREATE OR REPLACE FUNCTION datetime(seconds bigint, modifier text) RETURNS text LANGUAGE sql STABLE AS $$
  SELECT to_char(to_timestamp(seconds) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') $$;
-- strftime with the handful of fields in use; everything else in the format is copied as it is.
CREATE OR REPLACE FUNCTION strftime(fmt text, t text) RETURNS text LANGUAGE plpgsql VOLATILE AS $$
DECLARE at timestamp := (CASE WHEN t = 'now' THEN clock_timestamp() ELSE (t || ' UTC')::timestamptz END) AT TIME ZONE 'UTC';
        out text := ''; i int := 1; c text;
BEGIN
  WHILE i <= length(fmt) LOOP
    c := substr(fmt, i, 1);
    IF c = '%' AND i < length(fmt) THEN
      i := i + 1;
      out := out || CASE substr(fmt, i, 1)
        WHEN 'Y' THEN to_char(at, 'YYYY') WHEN 'm' THEN to_char(at, 'MM') WHEN 'd' THEN to_char(at, 'DD')
        WHEN 'H' THEN to_char(at, 'HH24') WHEN 'M' THEN to_char(at, 'MI') WHEN 'S' THEN to_char(at, 'SS')
        WHEN 's' THEN floor(extract(epoch FROM at AT TIME ZONE 'UTC'))::bigint::text ELSE '%' || substr(fmt, i, 1) END;
    ELSE out := out || c;
    END IF;
    i := i + 1;
  END LOOP;
  RETURN out;
END $$;
CREATE OR REPLACE FUNCTION strftime(fmt text, seconds bigint, modifier text) RETURNS text LANGUAGE sql VOLATILE AS $$
  SELECT strftime(fmt, datetime(seconds, modifier)) $$;
-- json_extract, for the places that read one field of a small document as text or ask whether it is there: text
-- as it is, true and false as 1 and 0, JSON's null as NULL. Every value comes out as text here, so SQL that
-- compares a field as a number does not use this (see `query::field`).
CREATE OR REPLACE FUNCTION json_extract(doc text, path text) RETURNS text LANGUAGE sql IMMUTABLE AS $$
  SELECT CASE jsonb_typeof(v) WHEN 'boolean' THEN CASE WHEN v = 'true' THEN '1' ELSE '0' END ELSE v #>> '{}' END
  FROM (SELECT jsonb_path_query_first(doc::jsonb, path::jsonpath) AS v) AS found $$;
-- total(): a sum that is a float, and 0 over no rows.
CREATE OR REPLACE AGGREGATE total(double precision) (SFUNC = float8pl, STYPE = double precision, INITCOND = '0');
