#!/usr/bin/env python3
"""Tests for tools/fd_history.py on synthetic football-data CSVs (no network, no game data):

  python tools/test_fd_history.py
"""
import csv, os, shutil, sys, tempfile, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import fd_history  # noqa: E402


def results(games, header=("HomeTeam", "AwayTeam", "FTHG", "FTAG")):
    lines = [",".join(header)] + [",".join(str(x) for x in g) for g in games]
    return "\n".join(lines) + "\n"


class Table(unittest.TestCase):
    def test_wins_draws_goals_and_points(self):
        rows = fd_history.table(results([("A", "B", 2, 0), ("B", "A", 1, 1), ("A", "C", 0, 1)]))
        self.assertEqual(rows[0], ("A", 1, 1, 1, 3, 2, 4))
        self.assertEqual({r[0] for r in rows}, {"A", "B", "C"})

    def test_unplayed_games_and_the_short_headers(self):
        text = results([("A", "B", 3, 1), ("B", "A", "", ""), ("", "A", 1, 0)], header=("HT", "AT", "HG", "AG"))
        self.assertEqual(fd_history.table(text)[0], ("A", 1, 0, 0, 3, 1, 3))

    def test_ties_on_goal_difference_then_goals(self):
        # A and B on 3 points; B has the better difference although A beat B
        games = [("A", "B", 1, 0), ("B", "C", 5, 0), ("C", "A", 3, 0)]
        self.assertEqual([r[0] for r in fd_history.table(results(games))][:2], ["B", "C"])

    def test_head_to_head_first_where_the_league_uses_it(self):
        # A and B end on 3 points: B has the better difference (+3 to 0), but A beat B
        games = [("A", "B", 1, 0), ("B", "C", 4, 0), ("C", "A", 1, 0), ("D", "C", 0, 1)]
        self.assertEqual([r[0] for r in fd_history.table(results(games))], ["C", "B", "A", "D"])
        self.assertEqual([r[0] for r in fd_history.table(results(games), h2h=True)], ["C", "A", "B", "D"])


class Names(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp(prefix='fd-history-')
        self.addCleanup(shutil.rmtree, self.d)

    def clubs_csv(self, name, rows):
        p = os.path.join(self.d, name)
        with open(p, "w", encoding="utf-8", newline="") as f:
            w = csv.DictWriter(f, ["id", "name_E", "country"])
            w.writeheader()
            w.writerows(rows)
        return p

    def test_words_expand_abbreviations_and_drop_fillers(self):
        self.assertEqual(fd_history.words("Raith Rvs"), ["raith", "rovers"])
        self.assertEqual(fd_history.words("Man Utd"), ["manchester", "united"])
        self.assertEqual(fd_history.words("Atlético de Madrid FC"), ["atletico", "madrid"])

    def test_later_files_override_names_and_keep_countries(self):
        base = self.clubs_csv("base.csv", [{"id": "1", "name_E": "Leicester", "country": "0"}, {"id": "2", "name_E": "Inter", "country": "2"}])
        mod = self.clubs_csv("mod.csv", [{"id": "1", "name_E": "Leicester City", "country": ""}])
        clubs = fd_history.name_map([base, mod])
        self.assertIn(("Leicester City", "0", {"leicester", "city"}), clubs)

    def test_full_name_from_a_short_one(self):
        clubs = [("Leicester City", "0", {"leicester", "city"}), ("Inter Milan", "2", {"inter", "milan"}),
                 ("Manchester United", "0", {"manchester", "united"}), ("Manchester City", "0", {"manchester", "city"})]
        self.assertEqual(fd_history.full_name("Leicester", clubs, "0"), "Leicester City")
        self.assertEqual(fd_history.full_name("Inter", clubs, "2"), "Inter Milan")
        self.assertEqual(fd_history.full_name("Man Utd", clubs, "0"), "Manchester United")
        # two clubs fit: the short name stays
        self.assertEqual(fd_history.full_name("Man", clubs, "0"), "Man")


class Fetch(unittest.TestCase):
    def test_a_cached_season_is_read_without_the_network(self):
        d = tempfile.mkdtemp(prefix='fd-cache-')
        self.addCleanup(shutil.rmtree, d)
        text = results([("A", "B", 1, 0)] * 40)
        with open(os.path.join(d, "E0_0607.csv"), "w", encoding="utf-8", newline="") as f:  # no CRLF on Windows: a download is bytes
            f.write(text)
        self.assertEqual(fd_history.fetch("E0", 2006, d), text)


if __name__ == '__main__':
    unittest.main()
