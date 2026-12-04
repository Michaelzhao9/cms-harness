-- Kelpwick Notes — data dump. Timestamps are UTC.

BEGIN TRANSACTION;
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (1, 'welcome-aboard', 'Welcome aboard', 'This handbook is for everyone who crews or works at the Kelpwick boatyard.
Read the [new crew checklist](/notes/new-crew-checklist) first, then the safety notes.
## Who to ask
- Yard: Petra Quayle
- Harbour office: Arno Brightwater
- Safety officer: Signe Tallow
If something in here is wrong, fix it. Every save keeps the old version.', 'Petra Quayle', 3, '2021-03-14T10:00:00Z', '2025-04-02T09:12:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (2, 'yard-hours-and-access', 'Yard hours and gate access', 'The yard is open 07:00 to 20:00 from April to October and 08:00 to 17:00 in winter.
The gate code changes on the first Monday of each month; the harbour office posts it on the crew board.
- Never prop the gate open.
- Sign in at the office if you stay after dark.
- Vans may park by the slipway only while loading.', 'Arno Brightwater', 4, '2021-03-20T12:30:00Z', '2026-02-11T16:40:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (3, 'rigging-checklist', 'Rigging checklist before every sail', 'Walk the boat bow to stern before casting off.
- Shrouds and stays: pins in, rings taped, no broken strands.
- Halyards free and not wrapped round the mast.
- Sheets led correctly, stopper knots tied.
- Furler turns freely; the furling line is not chafed.
- Boom vang and topping lift attached.
Anything doubtful: do not sail, write it on the defects board and tell the skipper.', 'Signe Tallow', 4, '2021-04-02T08:15:00Z', '2026-10-18T14:22:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (4, 'tide-and-current-tables', 'Tide and current tables', 'The harbour office prints the month of tides on the first of the month and pins it by the chart table.
The bar at the river mouth has 0.9 m at low water springs; keelboats cross from two hours before high water to two hours after.
## Currents
The ebb runs up to 3 knots past the breakwater at springs.
Plan to come home with the flood.
The table for December 2026 is in the chart room drawer marked TIDES.', 'Arno Brightwater', 13, '2021-04-10T07:00:00Z', '2026-11-29T06:30:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (5, 'vhf-radio-procedure', 'VHF radio procedure', 'Every boat carries a working VHF on channel 16 while under way.
The yard listens on channel 72; call Kelpwick Base for help with mooring.
## Distress
MAYDAY three times, boat name three times, position, nature of distress, number aboard.
If you hear a MAYDAY, stop talking, write it down and listen.', 'Signe Tallow', 2, '2021-05-01T09:00:00Z', '2025-09-30T11:05:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (6, 'man-overboard-drill', 'Man overboard drill', 'Shout MAN OVERBOARD and point. Keep pointing until the person is back aboard.
Throw the horseshoe buoy and danbuoy at once.
Press MOB on the plotter.
Come back with a figure-of-eight or a quick stop, approach to leeward, stop alongside.
We practise this on the first racing night of every month.', 'Signe Tallow', 3, '2021-05-12T17:30:00Z', '2026-06-03T19:45:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (7, 'bilge-pump-service', 'Bilge pump service', 'Every boat has an electric bilge pump with a float switch and a manual pump by the helm.
Once a month: lift the float switch by hand and check that the pump runs.
Clean the strum box; leaves and rope ends block it.
If the electric pump runs more than once a day the boat is taking water. Find out why before you sail.', 'Tobiah Fenn', 3, '2021-06-01T10:20:00Z', '2026-09-14T13:10:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (8, 'outboard-start-up', 'Starting the outboards', 'Tank vent open, squeeze the primer bulb until it is hard.
Choke on for a cold engine, gear in neutral, kill cord clipped to you.
Pull smoothly. After it starts, check the tell-tale stream of cooling water.
No stream: stop the engine at once and see [engine overheating](/notes/engine-overheating).', 'Tobiah Fenn', 2, '2021-06-15T08:00:00Z', '2025-05-20T08:30:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (9, 'fuel-dock-rules', 'Fuel dock rules', 'Engines off and nobody smoking on the fuel dock.
Close hatches before you fill; petrol vapour sinks into the bilge.
Use the absorbent pads for drips; spills go in the yellow bin.
Write the litres in the fuel book with the boat name.', 'Arno Brightwater', 2, '2021-07-03T11:00:00Z', '2026-03-08T10:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (10, 'first-aid-kits', 'First aid kits: where and what', 'Each boat has a kit in the locker under the companionway steps.
The big kit and the defibrillator are in the harbour office, next to the door.
Used something? Write it on the list inside the lid and the office restocks it.
Kits are checked on spring launch day.', 'Signe Tallow', 3, '2021-07-20T15:00:00Z', '2026-05-02T12:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (11, 'mooring-lines-and-fenders', 'Mooring lines and fenders', 'Bow line, stern line and two springs on every berth.
Fenders at the widest part of the hull, tied with a clove hitch and two half hitches.
Chafe guards where lines cross the toe rail.
Leave a little slack for the tide; the pontoons float, the piles do not.', 'Petra Quayle', 2, '2021-08-08T09:30:00Z', '2025-11-12T15:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (12, 'galley-rota', 'Galley rota', 'The clubhouse galley runs on a rota posted on the fridge.
- Monday and Thursday: racing crews cook.
- Saturday: the yard team.
- Sunday: whoever signs up first.
Clean as you go; the last person out empties the bins and turns off the urn.', 'Maren Oakes', 2, '2021-09-01T10:00:00Z', '2026-11-20T18:05:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (13, 'shore-power', 'Shore power hook-up', 'Plug in at the boat first, then at the pontoon pillar.
Unplug in the reverse order.
Never run a lead through water or across the walkway.
The pillar breakers are 16 A; a heater and a kettle together will trip them.', 'Tobiah Fenn', 2, '2021-09-18T13:00:00Z', '2025-08-21T09:40:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (14, 'weather-go-no-go', 'Weather: go or no-go', 'The skipper decides, but these are the yard limits for club boats:
- Mean wind over 20 knots or gusts over 28: no sailing.
- Visibility under 1 nautical mile: no sailing (see [fog procedure](/notes/fog-procedure)).
- Strong wind warning for the next six hours: no sailing.
Check the inshore forecast and the harbour office board before you go.', 'Signe Tallow', 4, '2021-10-05T07:45:00Z', '2026-10-30T07:10:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (15, 'winter-haul-out', 'Winter haul-out', 'Haul-out weekend is the last weekend of October.
Each boat: sails off and dry, battery out, water tanks drained, engine winterised.
The crane driver decides the order; do not be late with your boat.
Cradles are numbered; check yours against the yard plan before the lift.', 'Petra Quayle', 5, '2021-10-20T09:00:00Z', '2026-10-25T16:30:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (16, 'spring-launch', 'Spring launch day', 'Launch day is the second Saturday of April.
Before the lift: antifouling done, anodes new, seacocks closed and greased.
After the lift: open seacocks one by one and check each for drips before the next.
Re-rig with the [rigging checklist](/notes/rigging-checklist).', 'Petra Quayle', 3, '2022-03-01T10:00:00Z', '2026-04-11T17:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (17, 'old-mooring-fees', 'Mooring fees 2025 (old)', 'Mooring fees for 2025 are on the harbour office price list.
This page is out of date; see the office for current prices.', 'Dunstan Reef', 2, '2022-03-10T12:00:00Z', '2025-01-15T12:00:00Z', '2026-08-14T10:20:00Z');
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (18, 'knots-every-crew-member-knows', 'Knots every crew member knows', 'Bowline, clove hitch, round turn and two half hitches, cleat hitch, figure-of-eight stopper, sheet bend.
Practise them with your eyes closed; you will tie them in the dark one day.
The knot board is in the clubhouse by the window.', 'Signe Tallow', 2, '2022-04-02T14:00:00Z', '2025-03-03T10:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (19, 'reefing-the-mainsail', 'Reefing the mainsail', 'Reef early: if you are wondering whether to reef, reef.
Head up, ease the main sheet and the vang, lower the halyard to the reef mark.
Hook the cringle, tension the halyard, pull in the reefing line, then trim.
Tie the reef points round the foot of the sail, not round the boom.', 'Signe Tallow', 3, '2022-04-28T16:00:00Z', '2026-07-19T12:30:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (20, 'night-sailing-lights', 'Navigation lights at night', 'Under sail: red and green sidelights and a white sternlight, or a tricolour at the masthead.
Under engine: add the white steaming light.
At anchor: an all-round white light.
Test every light before you leave the berth; spare bulbs are in the chart room.', 'Arno Brightwater', 2, '2022-05-15T20:00:00Z', '2025-10-01T08:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (21, 'chart-room', 'The chart room', 'Paper charts for the bay and the river are in the plan chest, drawer per area.
Pencils and erasers only; no pens on charts.
The pilot books are on the shelf above. Return everything before you leave.', 'Arno Brightwater', 2, '2022-06-01T09:00:00Z', '2025-12-02T14:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (22, 'battery-care', 'Battery care', 'House and engine batteries are separate; the selector stays on BOTH only to start the engine.
Keep them above 12.2 V. Charge on shore power at least once a week in season.
In winter the batteries come home with the owner or sit on the charging bench.', 'Tobiah Fenn', 3, '2022-06-20T10:30:00Z', '2026-08-30T15:15:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (23, 'antifouling', 'Antifouling, the yearly job', 'Antifouling is done in March on the hard.
Wear the paper suits, gloves and masks from the tool shed; the paint is toxic.
Sand wet, never dry. Sheets go under the hull to catch the dust.
Two coats, three at the leading edges of keel and rudder.', 'Petra Quayle', 2, '2022-07-07T11:00:00Z', '2026-03-22T11:30:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (24, 'sail-locker', 'The sail locker', 'Sails are stored dry, folded and labelled with the boat name.
Wet sails go on the drying rail first, never straight into a bag.
Torn sail: tag it red and leave it on the repair shelf.', 'Petra Quayle', 2, '2022-08-01T09:00:00Z', '2025-06-14T10:45:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (25, 'guest-sailors', 'Taking guests out', 'Guests sign the guest book in the harbour office before they go aboard.
Every guest wears a lifejacket on deck, whatever their experience.
At most two guests per boat and a qualified skipper aboard.', 'Arno Brightwater', 2, '2022-08-19T13:00:00Z', '2026-05-28T09:20:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (26, 'lifejacket-inspection', 'Lifejacket inspection', 'Check your lifejacket before every sail: cylinder screwed in, green indicators showing, no damage to the bladder.
Once a year the safety officer inflates each one by mouth and leaves it overnight.
Out-of-date cylinders and firing heads are replaced from the office stock.', 'Signe Tallow', 3, '2022-09-10T09:00:00Z', '2026-04-05T16:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (27, 'engine-overheating', 'When the engine overheats', 'Alarm or no cooling water from the exhaust: throttle back and stop the engine as soon as it is safe.
Sail if you can; anchor if you must.
Usually it is a blocked inlet or a worn impeller; see [changing a raw-water impeller](/notes/impeller-change).
Do not open the coolant cap on a hot engine.', 'Tobiah Fenn', 3, '2022-10-02T12:00:00Z', '2026-07-01T10:30:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (28, 'impeller-change', 'Changing a raw-water impeller', 'Close the seacock first.
Remove the pump cover screws, pull the impeller out with two screwdrivers or the puller from the tool shed.
Count the vanes; find any missing pieces before you start the engine again.
Grease the new impeller, push it in turning the same way, new gasket, cover back on, seacock open.', 'Tobiah Fenn', 2, '2022-10-15T14:00:00Z', '2026-01-18T13:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (29, 'dinghy-park', 'The dinghy park', 'Dinghies live upside down on the racks, tied down, oars and bungs inside.
Every dinghy carries the owner name and berth number.
Unnamed dinghies are moved to the back of the yard after a month.', 'Arno Brightwater', 2, '2022-11-01T10:00:00Z', '2025-07-07T12:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (30, 'fog-procedure', 'Sailing in fog', 'If fog comes down while you are out: slow down, lifejackets on, radar reflector up.
Sound one long blast every two minutes under engine, one long and two short under sail.
Put someone in the bow to look and listen.
Call Kelpwick Base on channel 72 with your position.', 'Signe Tallow', 3, '2023-01-20T08:00:00Z', '2026-09-02T07:30:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (31, 'distress-flares', 'Distress flares', 'Flares are in the orange canister in the cockpit locker.
Red handflares at night or close to rescuers, orange smoke by day.
Hold them downwind and over the side.
Out-of-date flares go back to the harbour office, never in the bin.', 'Signe Tallow', 2, '2023-02-14T10:00:00Z', '2025-02-20T15:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (32, 'crew-roster', 'Crew roster and swaps', 'The roster for each month is posted by the 25th of the month before.
Swaps are fine; write both names on the roster and tell the skipper.
Cannot make it and nobody can swap? Tell the harbour office the day before.', 'Arno Brightwater', 4, '2023-03-03T09:00:00Z', '2026-11-27T12:40:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (33, 'galley-gas', 'Galley gas safety', 'The gas valve at the bottle is closed whenever the stove is not in use.
Light the match first, then open the burner.
Smell gas: turn off at the bottle, no switches, open hatches, pump the bilge by hand.', 'Maren Oakes', 2, '2023-04-01T11:00:00Z', '2026-02-02T10:10:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (34, 'waste-and-bilge-water', 'Waste and bilge water', 'Oily bilge water goes to the waste oil tank by the slipway, never over the side.
General rubbish in the black bins, recycling in the blue ones.
The pump-out station is on the end of pontoon B.', 'Petra Quayle', 2, '2023-05-09T13:00:00Z', '2025-09-09T09:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (35, 'tool-shed', 'The tool shed', 'Tools are signed out in the book on the shed door and back the same day.
Power tools only with the yard team present.
Broken tool: tag it and leave it on the bench.', 'Petra Quayle', 3, '2023-06-01T08:00:00Z', '2026-06-21T17:20:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (36, 'new-crew-checklist', 'New crew checklist', 'In your first month:
- Get a gate code and a locker from the harbour office.
- Read the safety notes and sign the safety sheet.
- Sail with three different skippers.
- Do one [man overboard drill](/notes/man-overboard-drill).
- Ask the harbour office for an API key if you will edit this handbook.', 'Petra Quayle', 4, '2023-07-15T10:00:00Z', '2026-11-25T09:30:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (37, 'racing-nights', 'Thursday racing nights', 'From May to September, first gun at 18:30.
Course cards are in the clubhouse; the race officer picks one by 18:00.
New crew are welcome; sign up on the board and you will be put on a boat.', 'Arno Brightwater', 3, '2023-08-03T18:00:00Z', '2026-05-07T20:30:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (38, 'storm-moorings', 'Storm moorings', 'Gale forecast: double every line, add extra springs, take headsails and biminis off.
Check the boat again at high water.
The yard team walks the pontoons every three hours during a gale and writes down what they fix.', 'Petra Quayle', 3, '2024-01-12T09:00:00Z', '2026-10-28T19:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (39, 'electronics-bench', 'The electronics bench', 'The bench in the back room has a soldering station, a multimeter and spare connectors.
Unplug the soldering iron when you leave.
Label any half-finished job with your name and the date.', 'Tobiah Fenn', 2, '2024-04-20T15:00:00Z', '2025-12-14T11:00:00Z', NULL);
INSERT INTO notes (id, slug, title, body, author, rev, created_at, updated_at, deleted_at) VALUES (40, 'lost-and-found', 'Lost and found', 'Found something? Put it in the lost and found box in the harbour office.
The box is emptied on the first of each month; unclaimed clothes go to the charity shop.', 'Arno Brightwater', 2, '2025-06-01T12:00:00Z', '2026-11-30T17:05:00Z', NULL);

INSERT INTO tags (id, name) VALUES (1, 'admin');
INSERT INTO tags (id, name) VALUES (2, 'dock');
INSERT INTO tags (id, name) VALUES (3, 'electrical');
INSERT INTO tags (id, name) VALUES (4, 'engine');
INSERT INTO tags (id, name) VALUES (5, 'galley');
INSERT INTO tags (id, name) VALUES (6, 'maintenance');
INSERT INTO tags (id, name) VALUES (7, 'navigation');
INSERT INTO tags (id, name) VALUES (8, 'radio');
INSERT INTO tags (id, name) VALUES (9, 'rigging');
INSERT INTO tags (id, name) VALUES (10, 'safety');
INSERT INTO tags (id, name) VALUES (11, 'training');
INSERT INTO tags (id, name) VALUES (12, 'weather');

INSERT INTO note_tags (note_id, tag_id) VALUES (1, 1);
INSERT INTO note_tags (note_id, tag_id) VALUES (1, 11);
INSERT INTO note_tags (note_id, tag_id) VALUES (2, 1);
INSERT INTO note_tags (note_id, tag_id) VALUES (2, 2);
INSERT INTO note_tags (note_id, tag_id) VALUES (3, 9);
INSERT INTO note_tags (note_id, tag_id) VALUES (3, 10);
INSERT INTO note_tags (note_id, tag_id) VALUES (4, 7);
INSERT INTO note_tags (note_id, tag_id) VALUES (4, 12);
INSERT INTO note_tags (note_id, tag_id) VALUES (5, 8);
INSERT INTO note_tags (note_id, tag_id) VALUES (5, 10);
INSERT INTO note_tags (note_id, tag_id) VALUES (6, 10);
INSERT INTO note_tags (note_id, tag_id) VALUES (6, 11);
INSERT INTO note_tags (note_id, tag_id) VALUES (7, 6);
INSERT INTO note_tags (note_id, tag_id) VALUES (7, 3);
INSERT INTO note_tags (note_id, tag_id) VALUES (8, 4);
INSERT INTO note_tags (note_id, tag_id) VALUES (9, 2);
INSERT INTO note_tags (note_id, tag_id) VALUES (9, 10);
INSERT INTO note_tags (note_id, tag_id) VALUES (9, 4);
INSERT INTO note_tags (note_id, tag_id) VALUES (10, 10);
INSERT INTO note_tags (note_id, tag_id) VALUES (11, 2);
INSERT INTO note_tags (note_id, tag_id) VALUES (11, 9);
INSERT INTO note_tags (note_id, tag_id) VALUES (12, 5);
INSERT INTO note_tags (note_id, tag_id) VALUES (12, 1);
INSERT INTO note_tags (note_id, tag_id) VALUES (13, 3);
INSERT INTO note_tags (note_id, tag_id) VALUES (13, 2);
INSERT INTO note_tags (note_id, tag_id) VALUES (14, 12);
INSERT INTO note_tags (note_id, tag_id) VALUES (14, 10);
INSERT INTO note_tags (note_id, tag_id) VALUES (15, 6);
INSERT INTO note_tags (note_id, tag_id) VALUES (15, 2);
INSERT INTO note_tags (note_id, tag_id) VALUES (16, 6);
INSERT INTO note_tags (note_id, tag_id) VALUES (16, 2);
INSERT INTO note_tags (note_id, tag_id) VALUES (17, 1);
INSERT INTO note_tags (note_id, tag_id) VALUES (18, 9);
INSERT INTO note_tags (note_id, tag_id) VALUES (18, 11);
INSERT INTO note_tags (note_id, tag_id) VALUES (19, 9);
INSERT INTO note_tags (note_id, tag_id) VALUES (20, 7);
INSERT INTO note_tags (note_id, tag_id) VALUES (20, 10);
INSERT INTO note_tags (note_id, tag_id) VALUES (21, 7);
INSERT INTO note_tags (note_id, tag_id) VALUES (22, 3);
INSERT INTO note_tags (note_id, tag_id) VALUES (22, 6);
INSERT INTO note_tags (note_id, tag_id) VALUES (23, 6);
INSERT INTO note_tags (note_id, tag_id) VALUES (24, 9);
INSERT INTO note_tags (note_id, tag_id) VALUES (24, 1);
INSERT INTO note_tags (note_id, tag_id) VALUES (25, 1);
INSERT INTO note_tags (note_id, tag_id) VALUES (25, 10);
INSERT INTO note_tags (note_id, tag_id) VALUES (26, 10);
INSERT INTO note_tags (note_id, tag_id) VALUES (26, 6);
INSERT INTO note_tags (note_id, tag_id) VALUES (27, 4);
INSERT INTO note_tags (note_id, tag_id) VALUES (27, 10);
INSERT INTO note_tags (note_id, tag_id) VALUES (28, 4);
INSERT INTO note_tags (note_id, tag_id) VALUES (28, 6);
INSERT INTO note_tags (note_id, tag_id) VALUES (29, 2);
INSERT INTO note_tags (note_id, tag_id) VALUES (30, 7);
INSERT INTO note_tags (note_id, tag_id) VALUES (30, 10);
INSERT INTO note_tags (note_id, tag_id) VALUES (30, 12);
INSERT INTO note_tags (note_id, tag_id) VALUES (31, 10);
INSERT INTO note_tags (note_id, tag_id) VALUES (32, 1);
INSERT INTO note_tags (note_id, tag_id) VALUES (33, 5);
INSERT INTO note_tags (note_id, tag_id) VALUES (33, 10);
INSERT INTO note_tags (note_id, tag_id) VALUES (34, 2);
INSERT INTO note_tags (note_id, tag_id) VALUES (34, 6);
INSERT INTO note_tags (note_id, tag_id) VALUES (35, 6);
INSERT INTO note_tags (note_id, tag_id) VALUES (36, 11);
INSERT INTO note_tags (note_id, tag_id) VALUES (36, 1);
INSERT INTO note_tags (note_id, tag_id) VALUES (37, 11);
INSERT INTO note_tags (note_id, tag_id) VALUES (38, 2);
INSERT INTO note_tags (note_id, tag_id) VALUES (38, 12);
INSERT INTO note_tags (note_id, tag_id) VALUES (39, 3);
INSERT INTO note_tags (note_id, tag_id) VALUES (40, 1);

INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (1, 1, 1, 'Welcome aboard', 'This handbook is for everyone who crews or works at the Kelpwick boatyard.
Read the [new crew checklist](/notes/new-crew-checklist) first, then the safety notes.
## Who to ask
- Yard: Petra Quayle
- Harbour office: Arno Brightwater', 'Petra Quayle', '2021-03-14T10:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (2, 2, 1, 'Yard hours and gate access', 'The yard is open 07:00 to 20:00 from April to October and 08:00 to 17:00 in winter.
The gate code changes on the first Monday of each month; the harbour office posts it on the crew board.', 'Arno Brightwater', '2021-03-20T12:30:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (3, 3, 1, 'Rigging checklist before every sail', 'Walk the boat bow to stern before casting off.
- Shrouds and stays: pins in, rings taped, no broken strands.
- Halyards free and not wrapped round the mast.
- Sheets led correctly, stopper knots tied.', 'Signe Tallow', '2021-04-02T08:15:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (4, 4, 1, 'Tide and current tables', 'The harbour office prints the month of tides on the first of the month and pins it by the chart table.', 'Arno Brightwater', '2021-04-10T07:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (5, 5, 1, 'VHF radio procedure', 'Every boat carries a working VHF on channel 16 while under way.
The yard listens on channel 72; call Kelpwick Base for help with mooring.
## Distress
MAYDAY three times, boat name three times, position, nature of distress, number aboard.', 'Signe Tallow', '2021-05-01T09:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (6, 6, 1, 'Man overboard drill', 'Shout MAN OVERBOARD and point. Keep pointing until the person is back aboard.
Throw the horseshoe buoy and danbuoy at once.
Press MOB on the plotter.', 'Signe Tallow', '2021-05-12T17:30:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (7, 7, 1, 'Bilge pump service', 'Every boat has an electric bilge pump with a float switch and a manual pump by the helm.
Once a month: lift the float switch by hand and check that the pump runs.', 'Tobiah Fenn', '2021-06-01T10:20:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (8, 8, 1, 'Starting the outboards', 'Tank vent open, squeeze the primer bulb until it is hard.
Choke on for a cold engine, gear in neutral, kill cord clipped to you.
Pull smoothly. After it starts, check the tell-tale stream of cooling water.', 'Tobiah Fenn', '2021-06-15T08:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (9, 9, 1, 'Fuel dock rules', 'Engines off and nobody smoking on the fuel dock.
Close hatches before you fill; petrol vapour sinks into the bilge.
Use the absorbent pads for drips; spills go in the yellow bin.', 'Arno Brightwater', '2021-07-03T11:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (10, 10, 1, 'First aid kits: where and what', 'Each boat has a kit in the locker under the companionway steps.
The big kit and the defibrillator are in the harbour office, next to the door.', 'Signe Tallow', '2021-07-20T15:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (11, 11, 1, 'Mooring lines and fenders', 'Bow line, stern line and two springs on every berth.
Fenders at the widest part of the hull, tied with a clove hitch and two half hitches.
Chafe guards where lines cross the toe rail.', 'Petra Quayle', '2021-08-08T09:30:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (12, 12, 1, 'Galley rota', 'The clubhouse galley runs on a rota posted on the fridge.
- Monday and Thursday: racing crews cook.
- Saturday: the yard team.
- Sunday: whoever signs up first.', 'Maren Oakes', '2021-09-01T10:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (13, 13, 1, 'Shore power hook-up', 'Plug in at the boat first, then at the pontoon pillar.
Unplug in the reverse order.
Never run a lead through water or across the walkway.', 'Tobiah Fenn', '2021-09-18T13:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (14, 14, 1, 'Weather: go or no-go', 'The skipper decides, but these are the yard limits for club boats:
- Mean wind over 20 knots or gusts over 28: no sailing.', 'Signe Tallow', '2021-10-05T07:45:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (15, 15, 1, 'Winter haul-out', 'Haul-out weekend is the last weekend of October.', 'Petra Quayle', '2021-10-20T09:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (16, 4, 2, 'Tide and current tables', 'The harbour office prints the month of tides on the first of the month and pins it by the chart table.', 'Tobiah Fenn', '2021-12-22T22:16:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (17, 16, 1, 'Spring launch day', 'Launch day is the second Saturday of April.
Before the lift: antifouling done, anodes new, seacocks closed and greased.', 'Petra Quayle', '2022-03-01T10:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (18, 17, 1, 'Mooring fees 2025 (old)', 'Mooring fees for 2025 are on the harbour office price list.', 'Dunstan Reef', '2022-03-10T12:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (19, 18, 1, 'Knots every crew member knows', 'Bowline, clove hitch, round turn and two half hitches, cleat hitch, figure-of-eight stopper, sheet bend.
Practise them with your eyes closed; you will tie them in the dark one day.', 'Signe Tallow', '2022-04-02T14:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (20, 19, 1, 'Reefing the mainsail', 'Reef early: if you are wondering whether to reef, reef.
Head up, ease the main sheet and the vang, lower the halyard to the reef mark.', 'Signe Tallow', '2022-04-28T16:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (21, 20, 1, 'Navigation lights at night', 'Under sail: red and green sidelights and a white sternlight, or a tricolour at the masthead.
Under engine: add the white steaming light.
At anchor: an all-round white light.', 'Arno Brightwater', '2022-05-15T20:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (22, 21, 1, 'The chart room', 'Paper charts for the bay and the river are in the plan chest, drawer per area.
Pencils and erasers only; no pens on charts.', 'Arno Brightwater', '2022-06-01T09:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (23, 22, 1, 'Battery care', 'House and engine batteries are separate; the selector stays on BOTH only to start the engine.', 'Tobiah Fenn', '2022-06-20T10:30:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (24, 23, 1, 'Antifouling, the yearly job', 'Antifouling is done in March on the hard.
Wear the paper suits, gloves and masks from the tool shed; the paint is toxic.
Sand wet, never dry. Sheets go under the hull to catch the dust.', 'Petra Quayle', '2022-07-07T11:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (25, 4, 3, 'Tide and current tables', 'The harbour office prints the month of tides on the first of the month and pins it by the chart table.', 'Arno Brightwater', '2022-07-29T18:04:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (26, 24, 1, 'The sail locker', 'Sails are stored dry, folded and labelled with the boat name.
Wet sails go on the drying rail first, never straight into a bag.', 'Petra Quayle', '2022-08-01T09:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (27, 25, 1, 'Taking guests out', 'Guests sign the guest book in the harbour office before they go aboard.
Every guest wears a lifejacket on deck, whatever their experience.', 'Arno Brightwater', '2022-08-19T13:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (28, 26, 1, 'Lifejacket inspection', 'Check your lifejacket before every sail: cylinder screwed in, green indicators showing, no damage to the bladder.', 'Signe Tallow', '2022-09-10T09:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (29, 27, 1, 'When the engine overheats', 'Alarm or no cooling water from the exhaust: throttle back and stop the engine as soon as it is safe.
Sail if you can; anchor if you must.', 'Tobiah Fenn', '2022-10-02T12:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (30, 28, 1, 'Changing a raw-water impeller', 'Close the seacock first.
Remove the pump cover screws, pull the impeller out with two screwdrivers or the puller from the tool shed.
Count the vanes; find any missing pieces before you start the engine again.', 'Tobiah Fenn', '2022-10-15T14:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (31, 29, 1, 'The dinghy park', 'Dinghies live upside down on the racks, tied down, oars and bungs inside.
Every dinghy carries the owner name and berth number.', 'Arno Brightwater', '2022-11-01T10:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (32, 2, 2, 'Yard hours and gate access', 'The yard is open 07:00 to 20:00 from April to October and 08:00 to 17:00 in winter.
The gate code changes on the first Monday of each month; the harbour office posts it on the crew board.
- Never prop the gate open.', 'Petra Quayle', '2022-11-07T19:51:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (33, 4, 4, 'Tide and current tables', 'The harbour office prints the month of tides on the first of the month and pins it by the chart table.', 'Arno Brightwater', '2023-01-07T14:07:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (34, 30, 1, 'Sailing in fog', 'If fog comes down while you are out: slow down, lifejackets on, radar reflector up.
Sound one long blast every two minutes under engine, one long and two short under sail.', 'Signe Tallow', '2023-01-20T08:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (35, 31, 1, 'Distress flares', 'Flares are in the orange canister in the cockpit locker.
Red handflares at night or close to rescuers, orange smoke by day.
Hold them downwind and over the side.', 'Signe Tallow', '2023-02-14T10:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (36, 15, 2, 'Winter haul-out', 'Haul-out weekend is the last weekend of October.', 'Petra Quayle', '2023-02-17T07:31:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (37, 32, 1, 'Crew roster and swaps', 'The roster for each month is posted by the 25th of the month before.', 'Arno Brightwater', '2023-03-03T09:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (38, 33, 1, 'Galley gas safety', 'The gas valve at the bottle is closed whenever the stove is not in use.
Light the match first, then open the burner.', 'Maren Oakes', '2023-04-01T11:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (39, 3, 2, 'Rigging checklist before every sail', 'Walk the boat bow to stern before casting off.
- Shrouds and stays: pins in, rings taped, no broken strands.
- Halyards free and not wrapped round the mast.
- Sheets led correctly, stopper knots tied.
- Furler turns freely; the furling line is not chafed.', 'Tobiah Fenn', '2023-04-07T18:04:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (40, 4, 5, 'Tide and current tables', 'The harbour office prints the month of tides on the first of the month and pins it by the chart table.', 'Arno Brightwater', '2023-04-25T10:07:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (41, 34, 1, 'Waste and bilge water', 'Oily bilge water goes to the waste oil tank by the slipway, never over the side.
General rubbish in the black bins, recycling in the blue ones.', 'Petra Quayle', '2023-05-09T13:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (42, 35, 1, 'The tool shed', 'Tools are signed out in the book on the shed door and back the same day.', 'Petra Quayle', '2023-06-01T08:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (43, 36, 1, 'New crew checklist', 'In your first month:
- Get a gate code and a locker from the harbour office.
- Read the safety notes and sign the safety sheet.', 'Petra Quayle', '2023-07-15T10:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (44, 37, 1, 'Thursday racing nights', 'From May to September, first gun at 18:30.', 'Arno Brightwater', '2023-08-03T18:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (45, 4, 6, 'Tide and current tables', 'The harbour office prints the month of tides on the first of the month and pins it by the chart table.', 'Tobiah Fenn', '2023-08-27T03:37:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (46, 38, 1, 'Storm moorings', 'Gale forecast: double every line, add extra springs, take headsails and biminis off.', 'Petra Quayle', '2024-01-12T09:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (47, 4, 7, 'Tide and current tables', 'The harbour office prints the month of tides on the first of the month and pins it by the chart table.', 'Petra Quayle', '2024-04-09T23:48:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (48, 39, 1, 'The electronics bench', 'The bench in the back room has a soldering station, a multimeter and spare connectors.
Unplug the soldering iron when you leave.', 'Tobiah Fenn', '2024-04-20T15:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (49, 14, 2, 'Weather: go or no-go', 'The skipper decides, but these are the yard limits for club boats:
- Mean wind over 20 knots or gusts over 28: no sailing.
- Visibility under 1 nautical mile: no sailing (see [fog procedure](/notes/fog-procedure)).', 'Signe Tallow', '2024-06-21T11:07:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (50, 1, 2, 'Welcome aboard', 'This handbook is for everyone who crews or works at the Kelpwick boatyard.
Read the [new crew checklist](/notes/new-crew-checklist) first, then the safety notes.
## Who to ask
- Yard: Petra Quayle
- Harbour office: Arno Brightwater
- Safety officer: Signe Tallow', 'Petra Quayle', '2024-07-05T10:30:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (51, 16, 2, 'Spring launch day', 'Launch day is the second Saturday of April.
Before the lift: antifouling done, anodes new, seacocks closed and greased.
After the lift: open seacocks one by one and check each for drips before the next.', 'Arno Brightwater', '2024-08-03T06:40:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (52, 32, 2, 'Crew roster and swaps', 'The roster for each month is posted by the 25th of the month before.', 'Signe Tallow', '2024-08-09T08:09:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (53, 4, 8, 'Tide and current tables', 'The harbour office prints the month of tides on the first of the month and pins it by the chart table.', 'Petra Quayle', '2024-10-09T03:35:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (54, 27, 2, 'When the engine overheats', 'Alarm or no cooling water from the exhaust: throttle back and stop the engine as soon as it is safe.
Sail if you can; anchor if you must.
Usually it is a blocked inlet or a worn impeller; see [changing a raw-water impeller](/notes/impeller-change).', 'Signe Tallow', '2024-10-12T20:18:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (55, 15, 3, 'Winter haul-out', 'Haul-out weekend is the last weekend of October.
Each boat: sails off and dry, battery out, water tanks drained, engine winterised.', 'Signe Tallow', '2024-10-19T19:51:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (56, 26, 2, 'Lifejacket inspection', 'Check your lifejacket before every sail: cylinder screwed in, green indicators showing, no damage to the bladder.
Once a year the safety officer inflates each one by mouth and leaves it overnight.', 'Arno Brightwater', '2024-11-04T19:47:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (57, 35, 2, 'The tool shed', 'Tools are signed out in the book on the shed door and back the same day.
Power tools only with the yard team present.', 'Petra Quayle', '2025-01-05T10:10:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (58, 3, 3, 'Rigging checklist before every sail', 'Walk the boat bow to stern before casting off.
- Shrouds and stays: pins in, rings taped, no broken strands.
- Halyards free and not wrapped round the mast.
- Sheets led correctly, stopper knots tied.
- Furler turns freely; the furling line is not chafed.
- Boom vang and topping lift attached.', 'Tobiah Fenn', '2025-01-30T11:24:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (59, 36, 2, 'New crew checklist', 'In your first month:
- Get a gate code and a locker from the harbour office.
- Read the safety notes and sign the safety sheet.
- Sail with three different skippers.', 'Signe Tallow', '2025-04-10T18:38:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (60, 4, 9, 'Tide and current tables', 'The harbour office prints the month of tides on the first of the month and pins it by the chart table.
The bar at the river mouth has 0.9 m at low water springs; keelboats cross from two hours before high water to two hours after.', 'Petra Quayle', '2025-05-04T11:45:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (61, 40, 1, 'Lost and found', 'Found something? Put it in the lost and found box in the harbour office.', 'Arno Brightwater', '2025-06-01T12:00:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (62, 2, 3, 'Yard hours and gate access', 'The yard is open 07:00 to 20:00 from April to October and 08:00 to 17:00 in winter.
The gate code changes on the first Monday of each month; the harbour office posts it on the crew board.
- Never prop the gate open.
- Sign in at the office if you stay after dark.', 'Petra Quayle', '2025-06-05T17:13:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (63, 15, 4, 'Winter haul-out', 'Haul-out weekend is the last weekend of October.
Each boat: sails off and dry, battery out, water tanks drained, engine winterised.
The crane driver decides the order; do not be late with your boat.', 'Petra Quayle', '2025-08-11T21:50:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (64, 6, 2, 'Man overboard drill', 'Shout MAN OVERBOARD and point. Keep pointing until the person is back aboard.
Throw the horseshoe buoy and danbuoy at once.
Press MOB on the plotter.
Come back with a figure-of-eight or a quick stop, approach to leeward, stop alongside.', 'Arno Brightwater', '2025-08-23T07:10:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (65, 19, 2, 'Reefing the mainsail', 'Reef early: if you are wondering whether to reef, reef.
Head up, ease the main sheet and the vang, lower the halyard to the reef mark.
Hook the cringle, tension the halyard, pull in the reefing line, then trim.', 'Tobiah Fenn', '2025-08-30T19:41:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (66, 10, 2, 'First aid kits: where and what', 'Each boat has a kit in the locker under the companionway steps.
The big kit and the defibrillator are in the harbour office, next to the door.
Used something? Write it on the list inside the lid and the office restocks it.', 'Tobiah Fenn', '2025-09-19T02:25:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (67, 22, 2, 'Battery care', 'House and engine batteries are separate; the selector stays on BOTH only to start the engine.
Keep them above 12.2 V. Charge on shore power at least once a week in season.', 'Arno Brightwater', '2025-09-30T08:40:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (68, 4, 10, 'Tide and current tables', 'The harbour office prints the month of tides on the first of the month and pins it by the chart table.
The bar at the river mouth has 0.9 m at low water springs; keelboats cross from two hours before high water to two hours after.
## Currents', 'Arno Brightwater', '2025-10-13T11:16:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (69, 14, 3, 'Weather: go or no-go', 'The skipper decides, but these are the yard limits for club boats:
- Mean wind over 20 knots or gusts over 28: no sailing.
- Visibility under 1 nautical mile: no sailing (see [fog procedure](/notes/fog-procedure)).
- Strong wind warning for the next six hours: no sailing.', 'Signe Tallow', '2025-10-18T01:28:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (70, 30, 2, 'Sailing in fog', 'If fog comes down while you are out: slow down, lifejackets on, radar reflector up.
Sound one long blast every two minutes under engine, one long and two short under sail.
Put someone in the bow to look and listen.', 'Signe Tallow', '2025-10-22T22:46:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (71, 37, 2, 'Thursday racing nights', 'From May to September, first gun at 18:30.
Course cards are in the clubhouse; the race officer picks one by 18:00.', 'Tobiah Fenn', '2025-11-06T06:22:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (72, 7, 2, 'Bilge pump service', 'Every boat has an electric bilge pump with a float switch and a manual pump by the helm.
Once a month: lift the float switch by hand and check that the pump runs.
Clean the strum box; leaves and rope ends block it.', 'Signe Tallow', '2025-12-07T18:52:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (73, 4, 11, 'Tide and current tables', 'The harbour office prints the month of tides on the first of the month and pins it by the chart table.
The bar at the river mouth has 0.9 m at low water springs; keelboats cross from two hours before high water to two hours after.
## Currents
The ebb runs up to 3 knots past the breakwater at springs.', 'Signe Tallow', '2026-03-01T16:37:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (74, 32, 3, 'Crew roster and swaps', 'The roster for each month is posted by the 25th of the month before.
Swaps are fine; write both names on the roster and tell the skipper.', 'Petra Quayle', '2026-04-29T20:18:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (75, 36, 3, 'New crew checklist', 'In your first month:
- Get a gate code and a locker from the harbour office.
- Read the safety notes and sign the safety sheet.
- Sail with three different skippers.
- Do one [man overboard drill](/notes/man-overboard-drill).', 'Tobiah Fenn', '2026-05-14T13:37:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (76, 38, 2, 'Storm moorings', 'Gale forecast: double every line, add extra springs, take headsails and biminis off.
Check the boat again at high water.', 'Arno Brightwater', '2026-06-10T08:40:00Z');
INSERT INTO revisions (id, note_id, rev, title, body, author, created_at) VALUES (77, 4, 12, 'Tide and current tables', 'The harbour office prints the month of tides on the first of the month and pins it by the chart table.
The bar at the river mouth has 0.9 m at low water springs; keelboats cross from two hours before high water to two hours after.
## Currents
The ebb runs up to 3 knots past the breakwater at springs.
Plan to come home with the flood.', 'Tobiah Fenn', '2026-10-14T21:03:00Z');

INSERT INTO api_keys (id, name, owner, key_prefix, key_hash, scope, created_at, last_used_at, revoked_at) VALUES (1, 'Petra laptop', 'Petra Quayle', 'kwk_w_8f', 'caabec73702369a3027c054c43cc7ee84f1f9f6fd4f29c8d79c15959d46c5ae4', 'write', '2023-07-15T10:30:00Z', '2026-11-25T09:30:00Z', NULL);
INSERT INTO api_keys (id, name, owner, key_prefix, key_hash, scope, created_at, last_used_at, revoked_at) VALUES (2, 'Harbour office PC', 'Arno Brightwater', 'kwk_w_2b', '314a1afbcc6d60d5acc54ad2f90a124428cf797124d75b49abf2d690019e6046', 'write', '2023-07-15T10:35:00Z', '2026-11-30T17:05:00Z', NULL);
INSERT INTO api_keys (id, name, owner, key_prefix, key_hash, scope, created_at, last_used_at, revoked_at) VALUES (3, 'Club website (read only)', 'Club website', 'kwk_r_5c', 'ab811f6e9cca672048fd19713086bf1bca8a001bab49165bc1fd3253cdfb3dbf', 'read', '2024-02-02T12:00:00Z', '2026-12-02T23:59:00Z', NULL);
INSERT INTO api_keys (id, name, owner, key_prefix, key_hash, scope, created_at, last_used_at, revoked_at) VALUES (4, 'Dunstan tablet', 'Dunstan Reef', 'kwk_w_0d', 'd222ce304f45d62bf0cecf83dc18c19330dd9a9ddc9cf4d33874a6f4e1eeaaf0', 'write', '2022-03-10T11:00:00Z', '2025-01-15T12:00:00Z', '2025-02-01T09:00:00Z');

INSERT INTO job_runs (id, name, started_at, finished_at, summary) VALUES (1, 'nightly', '2026-11-28T03:15:00Z', '2026-11-28T03:15:01Z', '{"revisions_pruned":1,"notes_purged":0,"sitemap_urls":42,"feed_entries":20}');
INSERT INTO job_runs (id, name, started_at, finished_at, summary) VALUES (2, 'nightly', '2026-11-29T03:15:00Z', '2026-11-29T03:15:02Z', '{"revisions_pruned":0,"notes_purged":0,"sitemap_urls":42,"feed_entries":20}');
INSERT INTO job_runs (id, name, started_at, finished_at, summary) VALUES (3, 'nightly', '2026-11-30T03:15:00Z', '2026-11-30T03:15:01Z', '{"revisions_pruned":0,"notes_purged":0,"sitemap_urls":42,"feed_entries":20}');
INSERT INTO job_runs (id, name, started_at, finished_at, summary) VALUES (4, 'nightly', '2026-12-01T03:15:00Z', '2026-12-01T03:15:01Z', '{"revisions_pruned":0,"notes_purged":0,"sitemap_urls":42,"feed_entries":20}');
INSERT INTO job_runs (id, name, started_at, finished_at, summary) VALUES (5, 'nightly', '2026-12-02T03:15:00Z', '2026-12-02T03:15:02Z', '{"revisions_pruned":0,"notes_purged":0,"sitemap_urls":42,"feed_entries":20}');

COMMIT;
