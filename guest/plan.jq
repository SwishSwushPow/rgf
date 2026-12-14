def nonblank: type == "string" and test("\\S");
def path_array: type == "array" and all(.[]; type == "string");

length == 1 and (.[0] |
    type == "object" and
    (keys - ["outcome","summary","generated","uncertain","unreproduced","evidence"] == []) and
    (.summary | nonblank) and (.evidence | type == "string") and
    (.outcome == "failed" or (.evidence | nonblank)) and
    (.generated | path_array) and (.uncertain | path_array) and
    ((has("unreproduced") | not) or (.unreproduced | path_array)) and
    ((.generated + .uncertain + (.unreproduced // [])) as $all |
        ($request[0].changes | map(select(.kind != "deleted") | {key:.path, value:true}) | from_entries) as $known |
        all($all[]; $known[.]) and ($all | length == (unique | length)) and
        (if .outcome == "complete" then
            (.generated | length > 0 and length == ($all | length))
        elif .outcome == "none" then $all == []
        else .outcome == "partial" or .outcome == "failed" end)))
