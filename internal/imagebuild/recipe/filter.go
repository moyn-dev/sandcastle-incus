package recipe

import (
	"bytes"
	"fmt"

	"github.com/moby/patternmatcher"
	"github.com/moby/patternmatcher/ignorefile"
)

// FilterInput is what Kitchen knows before it reads a file body: the recipe's name in the context, the names of
// the selected files and the ignore rules that apply, as control data.
type FilterInput struct {
	Recipe string   `json:"recipe"`
	Paths  []string `json:"paths"`
	Rules  string   `json:"ignore_rules"`
}

// FilterResult splits the selected names by the ignore rules. Kept keeps the input's order.
type FilterResult struct {
	Kept                []string `json:"kept"`
	Ignored             []string `json:"ignored"`
	RecipeVisibleToCopy bool     `json:"recipe_visible_to_copy"`
}

// Filter applies Docker ignore rules, with Moby's own matcher and reader, to the selected names. It only ever
// narrows the selection: a negation keeps a selected name, it never adds one. The recipe is given to the
// frontend apart either way; RecipeVisibleToCopy says whether COPY sees it too.
func Filter(in FilterInput) (FilterResult, error) {
	res := FilterResult{Kept: []string{}, Ignored: []string{}}
	if fault := PathFault(in.Recipe); fault != "" {
		return res, invalid("recipe %q %s", in.Recipe, fault)
	}
	patterns, err := ignorefile.ReadAll(bytes.NewReader([]byte(in.Rules)))
	if err != nil {
		return res, invalid("ignore rules: %v", err)
	}
	matcher, err := patternmatcher.New(patterns)
	if err != nil {
		return res, invalid("ignore rules: %v", err)
	}
	ignored := func(p string) (bool, error) {
		if len(patterns) == 0 {
			return false, nil
		}
		return matcher.MatchesOrParentMatches(p)
	}
	seen := map[string]bool{}
	for _, p := range in.Paths {
		if fault := PathFault(p); fault != "" {
			return res, invalid("path %q %s", p, fault)
		}
		if seen[p] {
			return res, invalid("path %q is named twice", p)
		}
		seen[p] = true
		skip, err := ignored(p)
		if err != nil {
			return res, fmt.Errorf("match %q: %w", p, err)
		}
		if skip {
			res.Ignored = append(res.Ignored, p)
		} else {
			res.Kept = append(res.Kept, p)
		}
	}
	skip, err := ignored(in.Recipe)
	if err != nil {
		return res, fmt.Errorf("match %q: %w", in.Recipe, err)
	}
	res.RecipeVisibleToCopy = !skip && seen[in.Recipe]
	return res, nil
}
