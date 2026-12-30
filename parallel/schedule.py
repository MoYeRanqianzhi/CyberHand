"""Timing rules of the fictional event, shared by artwork and handout.

Changing the launch time is deliberately a local fixture. The door time
belongs to the venue. The reminder and demo are offsets. No calendar,
recipient, personal data, model endpoint or notification service is used.
"""
from dataclasses import dataclass
from timeline import choose

VOICE={"zh":"发布会改到晚上八点。","en":"Move the launch to 8 PM."}


@dataclass(frozen=True)
class Plan:
    start: int
    doors: int=18*60
    notice: int=30
    opening: int=5

    @property
    def reminder(self):
        return self.start-self.notice

    @property
    def demo(self):
        return self.start+self.opening

    def display(self,lang,key):
        hour,minute=divmod(getattr(self,key),60)
        assert 0<=hour<24
        return choose(lang,f"{hour:02}:{minute:02}",
                      f"{hour%12 or 12}:{minute:02} {'PM' if hour>=12 else 'AM'}")


BEFORE=Plan(19*60)
AFTER=Plan(20*60)


def proof(lang):
    """Keep this example transparent about the single edited field."""
    fields=("doors","reminder","start","demo")
    return dict(example=True,request=VOICE[lang],
                before={k:BEFORE.display(lang,k) for k in fields},
                after={k:AFTER.display(lang,k) for k in fields},
                minutesBefore=AFTER.notice,minutesAfter=AFTER.opening)
