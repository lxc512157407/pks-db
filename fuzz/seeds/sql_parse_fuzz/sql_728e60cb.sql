select person_name,pet_name from
(select person.name as person_name, pet.name as pet_name, person.current_mood as person_mood, pet.current_mood as pet_mood
from person,pet) as t
where person_mood = pet_mood