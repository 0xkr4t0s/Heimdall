-- Area alerts (ADR-0069, card W3.7; GEO-007).
--
-- `area_alert` says what the operator wants to be told about an area of `geo.aoi`; `area_mover` is what
-- the last look at the position series left: who is in the area, and what has been told of them.
CREATE TABLE monitors.area_alert (
    aoi_id character varying(26) PRIMARY KEY REFERENCES geo.aoi(id) ON DELETE CASCADE,
    aircraft boolean NOT NULL,
    vessels boolean NOT NULL,
    -- Whom entering, leaving and going dark is told of. Loitering is told of anyone.
    who character varying(10) NOT NULL CHECK (who IN ('watched', 'any')),
    enter boolean NOT NULL,
    leave boolean NOT NULL,
    dark_min integer CHECK (dark_min BETWEEN 30 AND 10080),
    loiter_min integer CHECK (loiter_min BETWEEN 20 AND 1440),
    severity character varying(10) NOT NULL CHECK (severity IN ('info', 'warning', 'critical')),
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    -- The area's shape at the last look, and since when it has been looked at with that shape: nothing
    -- that happened before is told.
    shape character(32),
    since timestamp with time zone,
    checked_at timestamp with time zone,
    loiter_checked_at timestamp with time zone,
    -- Since when the collector has been hearing aircraft and vessels there without a break. Silence
    -- counts from then on.
    aircraft_since timestamp with time zone,
    vessels_since timestamp with time zone,
    CHECK (aircraft OR vessels),
    CHECK (enter OR leave OR dark_min IS NOT NULL OR loiter_min IS NOT NULL)
);

CREATE TABLE monitors.area_mover (
    aoi_id character varying(26) NOT NULL REFERENCES monitors.area_alert(aoi_id) ON DELETE CASCADE,
    kind character varying(10) NOT NULL CHECK (kind IN ('aircraft', 'vessel')),
    -- The transponder address, or the MMSI.
    mover_id character varying(9) NOT NULL,
    -- False for a while after it left, so that the positions of its stay aren't read as a new one.
    inside boolean NOT NULL,
    -- Null when it was there before anyone looked.
    entered_at timestamp with time zone,
    -- Its last position.
    ts timestamp with time zone NOT NULL,
    lat double precision NOT NULL,
    lon double precision NOT NULL,
    speed_kt real,
    course_deg real,
    landed boolean NOT NULL,
    -- Told of already.
    dark boolean NOT NULL,
    loitering boolean NOT NULL,
    PRIMARY KEY (aoi_id, kind, mover_id)
);
