// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server, a server that trains, serves and manages mimir models,
// created and owned by Gembit Soultan Shirazi.
// It is free to use for personal and other noncommercial purposes, for
// nonprofits, and for companies with fewer than 100 people and under
// 1,000,000 USD in yearly revenue, under the PolyForm Noncommercial and
// PolyForm Small Business licenses. Any other use needs a commercial
// license from Gembit Soultan Shirazi. See the LICENSE and LICENSING.md files
// at the root of this repository.

package api

import (
	"cmp"
	"errors"
	"fmt"
	"io"
	"math"
	"slices"
	"strconv"
	"strings"

	"github.com/gsoultan/mimir-server/internal/store"
)

// Recommendations from what similar ids have: for each row, the items
// that others like it have and it doesn't yet, from another list of who
// has what (order lines: a customer and a product, and how many). Others
// are like it when they share its value in the Same column, such as the
// customer's category, and are within NearKm of its place. No model is
// asked: it counts, so it can be built from a list alone.

// Columns a recommendation from similar ids adds.
const (
	colWithIt   = "Similar that have it"
	colUsual    = "Usual amount an order"
	colCompared = "Compared with"
	colWithin   = "Within km"
	colSays     = "Says"
	colFor      = "For"
	// The columns a plan adds with what to offer at each visit.
	colReorderOffer = "Reorder"
	colTryOffer     = "Try too"
	// What a row of colFor says.
	forReorder = "reorder"
	forNew     = "new"
)

const (
	earthRadiusKm = 6371.0
	// maxNearKm is the farthest a recommendation looks around each id.
	maxNearKm = 20_000.0
	// kmPerDegree is about how many km one degree of latitude spans.
	kmPerDegree = 111.2
)

// fromSimilar is what a recommendation from similar ids reads, as
// indexes: from the rows (-1 for unset) and from the list of who has what.
type fromSimilar struct {
	list              extraList
	listKey, listItem int
	listAmount        int
	// listName is the list's column with each item's name.
	listName                 int
	listLat, listLon         int
	listSame                 int
	lat, lon, same, kmColumn int
	km                       float64
	// reorderItem and reorderBy are the rows' columns for what each id
	// already takes and how much of it, when it reorders too.
	reorderItem, reorderBy int
}

// newFromSimilar makes ready a recommendation from the list r.FromList.
// find looks up a row's column, as newShape does.
func newFromSimilar(r store.SolutionResult, cols []string, key int, lists map[string]extraList, find func(name, what string, need bool) (int, error)) (*fromSimilar, error) {
	l, ok := lists[listKey(r.FromList)]
	if !ok {
		return nil, errShape("There's no list called %s to recommend from; add it first", r.FromList)
	}
	fs := &fromSimilar{list: l, lat: -1, lon: -1, same: -1, kmColumn: -1, listAmount: -1, listName: -1, listLat: -1, listLon: -1, listSame: -1, reorderItem: -1, reorderBy: -1}
	keyName := cmp.Or(strings.TrimSpace(r.FromKey), cols[key])
	if fs.listKey = l.col(keyName); fs.listKey < 0 {
		return nil, errShape("%s has no column called %s that says whose each row is. Pick the one that does", l.name, keyName)
	}
	if strings.TrimSpace(r.Item) == "" {
		return nil, errShape("Pick the column of %s with what to recommend", l.name)
	}
	if fs.listItem = l.col(r.Item); fs.listItem < 0 {
		return nil, errShape("%s has no column called %s with what to recommend", l.name, r.Item)
	}
	if a := strings.TrimSpace(r.FromAmount); a != "" {
		if fs.listAmount = l.col(a); fs.listAmount < 0 {
			return nil, errShape("%s has no column called %s with how many", l.name, a)
		}
	}
	if n := strings.TrimSpace(r.ItemName); n != "" {
		if fs.listName = l.col(n); fs.listName < 0 {
			return nil, errShape("%s has no column called %s with each item's name", l.name, n)
		}
	}
	var err error
	if fs.same, err = find(r.Same, "that similar rows share", false); err != nil {
		return nil, err
	}
	if fs.same >= 0 {
		fs.listSame = l.col(cols[fs.same])
	}
	if r.MinShare < 0 || r.MinShare > 100 {
		return nil, errShape("Keep what between 0 and 100 percent of them have")
	}
	if r.ReorderItem != "" || r.ReorderBy != "" {
		if fs.reorderItem, err = find(r.ReorderItem, "with what each row reorders", true); err != nil {
			return nil, err
		}
		if fs.reorderBy, err = find(r.ReorderBy, "with how much each row reorders", true); err != nil {
			return nil, err
		}
		if r.ReorderTop < 0 || r.ReorderTop > 100 {
			return nil, errShape("Reorder between 1 and 100 items for each id")
		}
	}
	for i, l := range r.Say {
		switch {
		case !slices.Contains([]string{"share", "have", "usual", "always", ""}, l.What):
			return nil, errShape("Line %d of the wording says when by %q; pick share, have, usual or always", i+1, l.What)
		case l.What != "always" && l.What != "" && l.Op != "at_least" && l.Op != "under":
			return nil, errShape("Line %d of the wording needs at least or under", i+1)
		case l.What == "usual" && fs.listAmount < 0:
			return nil, errShape("Line %d of the wording is about the usual amount; pick the column with how many first", i+1)
		}
	}
	near := strings.TrimSpace(r.NearKm)
	if near == "" {
		return fs, nil
	}
	if v, isN := parseNumber(near); isN {
		if !(v > 0 && v <= maxNearKm) {
			return nil, errShape("Look between 0 and %d km around each row", int(maxNearKm))
		}
		fs.km = v
	} else if fs.kmColumn, err = find(near, "with how many km to look around each row", true); err != nil {
		return nil, err
	}
	lat := cmp.Or(strings.TrimSpace(r.Lat), guessColumn(cols, "latitude", "lat"))
	lon := cmp.Or(strings.TrimSpace(r.Lon), guessColumn(cols, "longitude", "lon", "lng", "long"))
	if fs.lat, err = find(lat, "with each row's latitude", true); err != nil {
		return nil, err
	}
	if fs.lon, err = find(lon, "with each row's longitude", true); err != nil {
		return nil, err
	}
	fs.listLat, fs.listLon = l.col(cols[fs.lat]), l.col(cols[fs.lon])
	return fs, nil
}

// similarOne is one id that may be compared with: where it is, what it
// shares, and what it has.
type similarOne struct {
	id       string
	lat, lon float64 // radians
	// x, y, z is the place on a sphere of radius 1, for a fast distance.
	x, y, z float64
	placed  bool
	same    int // -1 when unknown
	has     []holding
}

// holding is how much of one item an id has in all (amount: returns,
// negative, take from it), and over how many lines that weren't returns
// (bought, lines), for how much it takes an order. known is false when
// none of its amounts is a number, so the usual amount skips it.
type holding struct {
	item   int
	amount float64
	bought float64
	lines  int
	known  bool
}

// setPlace puts o at lat, lon (radians).
func (o *similarOne) setPlace(lat, lon float64) {
	o.lat, o.lon, o.placed = lat, lon, true
	o.x, o.y, o.z = math.Cos(lat)*math.Cos(lon), math.Cos(lat)*math.Sin(lon), math.Sin(lat)
}

// chordWithin is the most the squared straight line through the Earth
// between two places on a sphere of radius 1 may be for them to be
// within km along its surface: the great-circle distance d and the chord
// c go together as c = 2 sin(d / 2R), so comparing chords is exact.
func chordWithin(km float64) float64 {
	c := 2 * math.Sin(min(km/(2*earthRadiusKm), math.Pi/2))
	return c * c
}

// place reads a latitude and longitude in degrees, in radians. Both
// must be inside the Earth's range, and 0, 0 (a place left empty) is no
// place.
func place(lat, lon string) (float64, float64, bool) {
	a, okA := parseCoord(lat)
	b, okB := parseCoord(lon)
	if !okA || !okB || math.Abs(a) > 90 || math.Abs(b) > 180 || (a == 0 && b == 0) {
		return 0, 0, false
	}
	return a * math.Pi / 180, b * math.Pi / 180, true
}

// parseCoord reads one coordinate in degrees as maps and spreadsheets
// write it: -6.2088, -6,2088 (a decimal comma), 6.2088° S, 106.8456 E.
// Unlike parseNumber it never reads a comma as thousands: -6,208 is
// -6.208 degrees, not -6208.
func parseCoord(s string) (float64, bool) {
	s = strings.ToUpper(strings.TrimSpace(s))
	if s == "" {
		return 0, false
	}
	sign := 1.0
	if n := len(s); s[n-1] == 'N' || s[n-1] == 'S' || s[n-1] == 'E' || s[n-1] == 'W' {
		if s[n-1] == 'S' || s[n-1] == 'W' {
			sign = -1
		}
		s = strings.TrimSpace(s[:n-1])
	}
	s = strings.TrimSpace(strings.TrimSuffix(strings.TrimSpace(s), "°"))
	if strings.Count(s, ",") == 1 && !strings.Contains(s, ".") {
		s = strings.Replace(s, ",", ".", 1)
	}
	v, err := strconv.ParseFloat(s, 64)
	if err != nil || math.IsNaN(v) || math.IsInf(v, 0) {
		return 0, false
	}
	if sign < 0 && v > 0 {
		v = -v
	}
	return v, true
}

// swapped reports whether a latitude and longitude only make sense the
// other way round, such as 106.8, -6.2 for a place in Jakarta.
func swapped(lat, lon string) bool {
	a, okA := parseCoord(lat)
	b, okB := parseCoord(lon)
	return okA && okB && math.Abs(a) > 90 && math.Abs(a) <= 180 && math.Abs(b) <= 90
}

func greatCircleKm(lat1, lon1, lat2, lon2 float64) float64 {
	h := func(v float64) float64 { s := math.Sin(v / 2); return s * s }
	a := h(lat2-lat1) + math.Cos(lat1)*math.Cos(lat2)*h(lon2-lon1)
	return 2 * earthRadiusKm * math.Asin(math.Sqrt(min(1, a)))
}

// recommendSimilar makes recommendations from what similar ids have.
func (sh *shape) recommendSimilar(next rowSource) (shaped, error) {
	fs := sh.similar
	l := fs.list
	items, sames := map[string]int{}, map[string]int{}
	var itemNames []string
	shownNames := firstNames{} // each item's name to show
	keyNames := firstNames{}
	sameOf := func(v string) int {
		v = normWord(v)
		if v == "" {
			return -1
		}
		k, ok := sames[v]
		if !ok {
			k = len(sames)
			sames[v] = k
		}
		return k
	}
	// Who has what, and where each one is when the list says.
	var ones []similarOne
	pool := map[string]int{}
	held := map[[2]int]int{} // one, item: the place in its has
	var places placeCount
	for _, row := range l.rows {
		id := normWord(cell(row, fs.listKey))
		name := cell(row, fs.listItem)
		if id == "" || name == "" {
			continue
		}
		u, ok := pool[id]
		if !ok {
			if len(pool) >= maxShapeRows {
				return shaped{}, errShape("%s has more than %d ids to compare", l.name, maxShapeRows)
			}
			u = len(ones)
			pool[id] = u
			ones = append(ones, similarOne{id: id, same: -1})
		}
		o := &ones[u]
		item, ok := items[name]
		if !ok {
			item = len(itemNames)
			items[name] = item
			itemNames = append(itemNames, name)
		}
		shownNames.see(name, cell(row, fs.listName))
		amount, isN := 1.0, true
		if fs.listAmount >= 0 {
			amount, isN = parseNumber(cell(row, fs.listAmount))
		}
		at, ok := held[[2]int{u, item}]
		if !ok {
			at = len(o.has)
			held[[2]int{u, item}] = at
			o.has = append(o.has, holding{item: item})
		}
		if isN {
			// A return is a negative amount and takes from the total.
			h := &o.has[at]
			h.amount += amount
			h.known = true
			if amount > 0 {
				h.bought += amount
				h.lines++
			}
		}
		if !o.placed && fs.listLat >= 0 && fs.listLon >= 0 {
			lat, lon := cell(row, fs.listLat), cell(row, fs.listLon)
			if rlat, rlon, ok := place(lat, lon); ok {
				o.setPlace(rlat, rlon)
			}
			places.count(o.placed, lat, lon)
		}
		if o.same < 0 && fs.listSame >= 0 {
			o.same = sameOf(cell(row, fs.listSame))
		}
	}
	held = nil
	// The rows to recommend for; their place and what they share win
	// over the list's.
	type ask struct {
		similarOne
		self int // its place in ones, or -1
		km   float64
	}
	var asks []ask
	seen := map[string]bool{}
	// reorders are what each ask (by its place in asks) already takes.
	type reorder struct {
		item string
		by   float64
	}
	reorders := map[string][]reorder{}
	for {
		row, err := next()
		if err != nil {
			if errors.Is(err, io.EOF) {
				break
			}
			return shaped{}, err
		}
		shown := cell(row, sh.key)
		id := normWord(shown)
		keyNames.see(id, cell(row, sh.keyName))
		if id != "" && fs.reorderItem >= 0 {
			// Each row is one item it takes; the first row places it.
			if item := cell(row, fs.reorderItem); item != "" {
				by, isN := parseNumber(cell(row, fs.reorderBy))
				if isN && by > 0 && !slices.ContainsFunc(reorders[id], func(r reorder) bool { return r.item == item }) {
					reorders[id] = append(reorders[id], reorder{item: item, by: by})
				}
			}
		}
		if id == "" || seen[id] {
			continue
		}
		if len(asks) >= maxShapeRows {
			return shaped{}, errShape("Recommendations are for up to %d ids", maxShapeRows)
		}
		seen[id] = true
		a := ask{similarOne: similarOne{id: shown, same: -1}, self: -1, km: fs.km}
		if u, ok := pool[id]; ok {
			a.similarOne, a.self = ones[u], u
			a.id = shown
		}
		if fs.lat >= 0 {
			lat, lon := cell(row, fs.lat), cell(row, fs.lon)
			if rlat, rlon, ok := place(lat, lon); ok {
				a.setPlace(rlat, rlon)
			}
			places.count(a.placed, lat, lon)
		}
		if fs.same >= 0 {
			if v := sameOf(cell(row, fs.same)); v >= 0 {
				a.same = v
			}
		}
		if fs.kmColumn >= 0 {
			v, isN := parseNumber(cell(row, fs.kmColumn))
			if isN && v > 0 {
				a.km = min(v, maxNearKm)
			}
		}
		if a.self >= 0 {
			o := &ones[a.self]
			o.lat, o.lon, o.x, o.y, o.z, o.placed, o.same = a.lat, a.lon, a.x, a.y, a.z, a.placed, a.same
		}
		asks = append(asks, a)
	}
	if places.swapped > places.placed {
		return shaped{}, errShape("The latitude and longitude look swapped: %d places only make sense the other way round, such as %s, %s. Latitude goes from -90 to 90; pick the columns the other way round", places.swapped, places.lat, places.lon)
	}
	// The placed ones sorted by latitude, so a look around a place reads
	// only the band of latitudes it can reach.
	var byLat []int
	for u := range ones {
		if ones[u].placed {
			byLat = append(byLat, u)
		}
	}
	slices.SortFunc(byLat, func(a, b int) int { return cmp.Compare(ones[a].lat, ones[b].lat) })

	cols := sh.plan.columns
	header := []string{cols[sh.key], colRank, l.header[fs.listItem], colWithIt}
	if fs.listAmount >= 0 {
		header = append(header, colUsual)
	}
	header = append(header, colCompared, colWithin)
	if len(sh.r.Say) > 0 {
		header = append(header, colSays)
	}
	if fs.reorderItem >= 0 {
		header = append(header, cols[fs.reorderBy], colFor)
	}
	itemName := ""
	if fs.listName >= 0 {
		itemName = l.header[fs.listName]
	}
	header, notes := sh.nameHeader(header, itemName)

	// Per item, reused for every ask: whether the ask has it (owned holds
	// the ask's number + 1), how many like it have it, and their amounts.
	owned := make([]int, len(itemNames))
	with := make([]int, len(itemNames))
	amounts := make([][]float64, len(itemNames))
	usual := make([]float64, len(itemNames))
	var touched, near []int
	var out [][]string
	// Why ids got nothing new, for people: nobody like them to compare
	// with, they have all the others have, or none of it is had by
	// enough of them.
	var lonely, hasAll, tooFew int
	for n, a := range asks {
		alike := func(u int) bool {
			return u != a.self && (fs.same < 0 || a.same < 0 || ones[u].same == a.same)
		}
		near = near[:0]
		// within is the km the others were within; empty when they were
		// compared at any distance.
		within := ""
		everyone := func() {
			for u := range ones {
				if alike(u) {
					near = append(near, u)
				}
			}
		}
		switch {
		case a.km > 0 && a.placed:
			// The band is a little wider than the circle, so no one at
			// its edge is missed; the chord decides.
			reach := a.km / kmPerDegree * 1.01 * math.Pi / 180
			limit := chordWithin(a.km)
			from, _ := slices.BinarySearchFunc(byLat, a.lat-reach, func(u int, v float64) int { return cmp.Compare(ones[u].lat, v) })
			for _, u := range byLat[from:] {
				o := &ones[u]
				if o.lat > a.lat+reach {
					break
				}
				dx, dy, dz := o.x-a.x, o.y-a.y, o.z-a.z
				if dx*dx+dy*dy+dz*dz <= limit && alike(u) {
					near = append(near, u)
				}
			}
			within = roundCell(a.km)
			if len(near) == 0 {
				// Nobody close enough: what everyone like it has.
				everyone()
				within = ""
			}
		default:
			everyone()
		}
		if !sh.r.KeepOwned {
			for _, h := range a.has {
				owned[h.item] = n + 1
			}
		}
		// What it reorders comes first, and isn't offered again as new.
		rank := 0
		if fs.reorderItem >= 0 {
			rs := reorders[normWord(a.id)]
			slices.SortStableFunc(rs, func(x, y reorder) int { return cmp.Compare(y.by, x.by) })
			for _, r := range rs[:min(len(rs), cmp.Or(sh.r.ReorderTop, 5))] {
				rank++
				row := []string{a.id, fmt.Sprint(rank), r.item, ""}
				if fs.listAmount >= 0 {
					row = append(row, "")
				}
				row = append(row, "", "")
				if len(sh.r.Say) > 0 {
					row = append(row, "")
				}
				out = append(out, sh.withNames(append(row, roundCell(r.by), forReorder), keyNames[normWord(a.id)], shownNames[r.item]))
			}
			// What's new to it ranks on its own, from 1.
			rank = 0
			for _, r := range rs {
				if i, ok := items[r.item]; ok {
					owned[i] = n + 1
				}
			}
		}
		touched = touched[:0]
		for _, u := range near {
			for _, h := range ones[u].has {
				if h.known && h.amount <= 0 {
					// All of it went back: they don't have it.
					continue
				}
				if owned[h.item] == n+1 {
					continue
				}
				if with[h.item] == 0 {
					touched = append(touched, h.item)
				}
				with[h.item]++
				if h.known && h.lines > 0 {
					// Each one's own amount an order, so one with many
					// orders counts as much as one with few.
					amounts[h.item] = append(amounts[h.item], h.bought/float64(h.lines))
				}
			}
		}
		for _, i := range touched {
			v := amounts[i]
			switch k := len(v); {
			case k == 0:
				usual[i] = math.Inf(-1)
			default:
				slices.Sort(v)
				if k%2 == 1 {
					usual[i] = v[k/2]
				} else {
					usual[i] = (v[k/2-1] + v[k/2]) / 2
				}
			}
		}
		slices.SortFunc(touched, func(x, y int) int {
			return cmp.Or(cmp.Compare(with[y], with[x]), cmp.Compare(usual[y], usual[x]), strings.Compare(itemNames[x], itemNames[y]))
		})
		switch {
		case len(near) == 0:
			lonely++
		case len(touched) == 0:
			hasAll++
		}
		if m := sh.r.MinShare; m > 0 {
			// Only what at least m percent of them have: 8 of 10 is 80.
			before := len(touched)
			touched = slices.DeleteFunc(touched, func(i int) bool {
				if with[i]*100 < m*len(near) {
					with[i], amounts[i] = 0, amounts[i][:0]
					return true
				}
				return false
			})
			if before > 0 && len(touched) == 0 {
				tooFew++
			}
		}
		for _, i := range touched[:min(len(touched), sh.r.Top)] {
			rank++
			row := []string{a.id, fmt.Sprint(rank), itemNames[i], fmt.Sprint(with[i])}
			if fs.listAmount >= 0 {
				u := ""
				if !math.IsInf(usual[i], -1) {
					u = roundCell(usual[i])
				}
				row = append(row, u)
			}
			row = append(row, fmt.Sprint(len(near)), within)
			if len(sh.r.Say) > 0 {
				row = append(row, sayLine(sh.r.Say, cmp.Or(shownNames[itemNames[i]], itemNames[i]), with[i], len(near), usual[i], within))
			}
			if fs.reorderItem >= 0 {
				row = append(row, "", forNew)
			}
			out = append(out, sh.withNames(row, keyNames[normWord(a.id)], shownNames[itemNames[i]]))
		}
		for _, i := range touched {
			with[i], amounts[i] = 0, amounts[i][:0]
		}
	}
	if w := sh.similarWarnings(len(asks), len(out), lonely, hasAll, tooFew); len(w) > 0 {
		notes["warnings"] = w
	}
	return shaped{header: header, rows: sliceRows(out), key: 0, notes: notesOrNil(notes)}, nil
}

// similarWarnings says, for people, why ids got no recommendation from
// similar ones: of asked ids, got rows came out; lonely had nobody like
// them to compare with, hasAll already have all the others have, and
// tooFew had nothing enough of them have.
func (sh *shape) similarWarnings(asked, got, lonely, hasAll, tooFew int) []string {
	fs, cols := sh.similar, sh.plan.columns
	l := fs.list
	var w []string
	if fs.same >= 0 && fs.listSame < 0 {
		// Only the ids among the rows say what they are, so everyone
		// else in the list is never alike.
		w = append(w, fmt.Sprintf("%s has no %s column, so each row is only compared with the other rows here, not with everyone in %s. Add %s to %s, or stop matching on it.",
			l.name, cols[fs.same], l.name, cols[fs.same], l.name))
	}
	if asked == 0 {
		return append(w, fmt.Sprintf("No row has a %s, so there was no one to recommend for.", cols[sh.key]))
	}
	if got == 0 {
		w = append(w, "Nobody got a recommendation.")
	}
	if lonely > 0 {
		what := "else in " + l.name
		if fs.same >= 0 {
			what = fmt.Sprintf("with the same %s in %s", cols[fs.same], l.name)
		}
		w = append(w, fmt.Sprintf("%d of %d had no one %s to compare with.", lonely, asked, what))
	}
	if hasAll > 0 {
		w = append(w, fmt.Sprintf("%d of %d already have everything the ones like them have.", hasAll, asked))
	}
	if tooFew > 0 {
		w = append(w, fmt.Sprintf("%d of %d got nothing because no item is had by at least %d%% of the ones like them. Try a lower share.", tooFew, asked, sh.r.MinShare))
	}
	return w
}

// placeCount counts places read, and those that only make sense with
// latitude and longitude the other way round, keeping one of them.
type placeCount struct {
	placed, swapped int
	lat, lon        string
}

func (c *placeCount) count(placed bool, lat, lon string) {
	switch {
	case placed:
		c.placed++
	case swapped(lat, lon):
		if c.swapped == 0 {
			c.lat, c.lon = lat, lon
		}
		c.swapped++
	}
}

func b2i(b bool) int {
	if b {
		return 1
	}
	return 0
}

// sayLine is the wording of one recommendation: the first line of say
// whose condition holds, with its values put in; empty when none does.
func sayLine(say []store.SolutionSay, item string, have, of int, usual float64, km string) string {
	share := 0.0
	if of > 0 {
		share = float64(have) * 100 / float64(of)
	}
	known := !math.IsInf(usual, -1)
	for _, l := range say {
		var v float64
		switch l.What {
		case "share":
			v = share
		case "have":
			v = float64(have)
		case "usual":
			if !known {
				continue
			}
			v = usual
		}
		if always := l.What == "always" || l.What == ""; !always && ((l.Op == "at_least" && v < l.Value) || (l.Op == "under" && v >= l.Value)) {
			continue
		}
		u := ""
		if known {
			u = roundCell(usual)
		}
		return strings.NewReplacer(
			"{item}", item, "{have}", fmt.Sprint(have), "{of}", fmt.Sprint(of),
			"{share}", fmt.Sprintf("%d%%", int(math.Round(share))), "{usual}", u, "{km}", km,
		).Replace(l.Text)
	}
	return ""
}

// withOffers makes a plan's rows one visit for each id, putting first by
// the sum of its rows' numbers, and adds what to offer at it: what it
// reorders and what similar ones have.
func (sh *shape) withOffers(rows []held) ([]held, error) {
	all := make([][]string, len(rows))
	for i, h := range rows {
		all[i] = h.row
	}
	got, err := sh.recommendSimilar(sliceRows(all))
	if err != nil {
		return nil, err
	}
	type offer struct{ reorder, try []string }
	offers := map[string]*offer{}
	usualAt, forAt := slices.Index(got.header, colUsual), slices.Index(got.header, colFor)
	ofAt := slices.Index(got.header, colCompared)
	// What to offer goes by its name when the list has one, as the last
	// column.
	item := func(row []string) string {
		if sh.similar.listName >= 0 {
			return cmp.Or(row[len(row)-1], row[2])
		}
		return row[2]
	}
	for {
		row, err := got.rows()
		if err != nil {
			if errors.Is(err, io.EOF) {
				break
			}
			return nil, err
		}
		id := normWord(row[0])
		o := offers[id]
		if o == nil {
			o = &offer{}
			offers[id] = o
		}
		if forAt >= 0 && row[forAt] == forReorder {
			o.reorder = append(o.reorder, fmt.Sprintf("%s (%s)", item(row), row[forAt-1]))
			continue
		}
		what := fmt.Sprintf("%s/%s", row[3], row[ofAt])
		if usualAt >= 0 && row[usualAt] != "" {
			what += ", ~" + row[usualAt]
		}
		o.try = append(o.try, fmt.Sprintf("%s (%s)", item(row), what))
	}
	// One visit for each id: its first row, put first by the sum.
	var out []held
	at := map[string]int{}
	merged := map[int]bool{}
	for _, h := range rows {
		id := normWord(cell(h.row, sh.key))
		if i, ok := at[id]; ok && id != "" {
			if h.isN {
				out[i].n += h.n
				out[i].isN = true
			}
			merged[i] = true
			continue
		}
		at[id] = len(out)
		out = append(out, h)
	}
	// A visit of several rows shows their sum, and no one row's why.
	byAt, whyAt := -1, -1
	if sh.by >= 0 {
		byAt = slices.Index(sh.keep, sh.by)
		whyAt = slices.Index(sh.keep, slices.Index(sh.plan.columns, sh.plan.columns[sh.by]+" why"))
	}
	for i := range out {
		if !merged[i] {
			continue
		}
		out[i].cells = slices.Clone(out[i].cells)
		if byAt >= 0 && out[i].isN {
			out[i].cells[byAt] = roundCell(out[i].n)
		}
		if whyAt >= 0 {
			out[i].cells[whyAt] = ""
		}
	}
	for i := range out {
		o := offers[normWord(cell(out[i].row, sh.key))]
		if o == nil {
			o = &offer{}
		}
		cells := slices.Clone(out[i].cells)
		if sh.similar.reorderItem >= 0 {
			cells = append(cells, strings.Join(o.reorder, "; "))
		}
		out[i].cells = append(cells, strings.Join(o.try, "; "))
	}
	return out, nil
}
