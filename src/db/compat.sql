-- SQLite's functions, as far as this project's SQL uses them, for a Postgres database: the SQL then reads the same
-- on both. Times are UTC text ('YYYY-MM-DD HH:MM:SS'), as SQLite gives them.
CREATE OR REPLACE FUNCTION datetime(t text) RETURNS text LANGUAGE sql VOLATILE AS $$
  SELECT to_char((CASE WHEN t = 'now' THEN clock_timestamp() ELSE (t || ' UTC')::timestamptz END) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') $$;
CREATE OR REPLACE FUNCTION datetime(t text, modifier text) RETURNS text LANGUAGE sql VOLATILE AS $$
  SELECT to_char(((CASE WHEN t = 'now' THEN clock_timestamp() ELSE (t || ' UTC')::timestamptz END) + modifier::interval) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') $$;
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
