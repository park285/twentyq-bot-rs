WITH normalized AS (
    SELECT CASE lower(trim(category))
        WHEN '음식' THEN 'food'
        WHEN '생물' THEN 'organism'
        WHEN '사물' THEN 'object'
        WHEN '일상 사물' THEN 'object'
        WHEN '장소' THEN 'place'
        WHEN '개념' THEN 'concept'
        WHEN '영화' THEN 'movie'
        WHEN '사자성어/속담' THEN 'idiom_proverb'
        WHEN '사자성어 / 속담' THEN 'idiom_proverb'
        WHEN '속담/사자성어' THEN 'idiom_proverb'
        WHEN '속담·사자성어' THEN 'idiom_proverb'
        WHEN '사자성어' THEN 'idiom_proverb'
        WHEN '속담' THEN 'idiom_proverb'
        WHEN 'idiom/proverb' THEN 'idiom_proverb'
        ELSE lower(trim(category))
    END AS category, result
    FROM game_sessions
)
SELECT category, count(*), count(*) FILTER(WHERE result = 'CORRECT'),
       1.0 * count(*) FILTER(WHERE result = 'SURRENDER') / count(*)
FROM normalized
GROUP BY category ORDER BY count(*) DESC, category
