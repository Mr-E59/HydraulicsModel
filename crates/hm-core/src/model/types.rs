//! Enumerations with EPANET's numeric values (`types.h`), so that a model
//! dump can be compared with the oracle's integer codes directly.

macro_rules! code_enum {
    ($(#[$m:meta])* $name:ident { $($(#[$vm:meta])* $v:ident = $n:expr),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u8)]
        pub enum $name { $($(#[$vm])* $v = $n),+ }
        impl $name {
            /// EPANET's integer code.
            pub fn code(self) -> i32 { self as i32 }
            /// From EPANET's integer code.
            pub fn from_code(c: i32) -> Option<Self> {
                match c { $($n => Some($name::$v),)+ _ => None }
            }
        }
    };
}

code_enum!(
    /// `NodeType`.
    NodeType { Junction = 0, Reservoir = 1, Tank = 2 }
);
code_enum!(
    /// `LinkType`. The order matters: EPANET compares types with `<`/`>`.
    LinkType { CvPipe = 0, Pipe = 1, Pump = 2, Prv = 3, Psv = 4, Pbv = 5, Fcv = 6, Tcv = 7, Gpv = 8, Pcv = 9 }
);
code_enum!(
    /// `StatusType`. The order matters (`status <= CLOSED`).
    Status {
        XHead = 0, TempClosed = 1, Closed = 2, Open = 3, Active = 4, XFlow = 5, XFcv = 6,
        XPressure = 7, Filling = 8, Emptying = 9, Overflowing = 10,
    }
);
code_enum!(
    /// `CurveType`.
    CurveType { Volume = 0, Pump = 1, Efficiency = 2, HeadLoss = 3, Generic = 4, Valve = 5 }
);
code_enum!(
    /// `PumpType`.
    PumpType { ConstHp = 0, PowerFunc = 1, Custom = 2, NoCurve = 3 }
);
code_enum!(
    /// `SourceType`.
    SourceType { Concen = 0, Mass = 1, Setpoint = 2, FlowPaced = 3 }
);
code_enum!(
    /// `ControlType`.
    ControlType { LowLevel = 0, HiLevel = 1, Timer = 2, TimeOfDay = 3 }
);
code_enum!(
    /// `HeadLossType` (`Formflag`).
    HeadLoss { HazenWilliams = 0, DarcyWeisbach = 1, ChezyManning = 2 }
);
code_enum!(
    /// `UnitsType`.
    UnitSystem { Us = 0, Si = 1 }
);
code_enum!(
    /// `FlowUnitsType`. The order matters (`Flowflag >= LPS` means SI).
    FlowUnits { Cfs = 0, Gpm = 1, Mgd = 2, Imgd = 3, Afd = 4, Lps = 5, Lpm = 6, Mld = 7, Cmh = 8, Cmd = 9, Cms = 10 }
);
code_enum!(
    /// `PressureUnitsType`.
    PressureUnits { Psi = 0, Kpa = 1, Meters = 2, Bar = 3, Feet = 4, Default = 5 }
);
code_enum!(
    /// `MixType`.
    MixModel { Mix1 = 0, Mix2 = 1, Fifo = 2, Lifo = 3 }
);
code_enum!(
    /// `QualType`.
    QualityType { None = 0, Chem = 1, Age = 2, Trace = 3 }
);
code_enum!(
    /// `DemandModelType`.
    DemandModel { Dda = 0, Pda = 1 }
);

/// Indexes into the unit conversion table `Ucf` (`FieldType` in EPANET).
#[allow(missing_docs)]
pub mod field {
    pub const ELEV: usize = 0;
    pub const DEMAND: usize = 1;
    pub const HEAD: usize = 2;
    pub const PRESSURE: usize = 3;
    pub const QUALITY: usize = 4;
    pub const LENGTH: usize = 5;
    pub const DIAM: usize = 6;
    pub const FLOW: usize = 7;
    pub const VELOCITY: usize = 8;
    pub const HEADLOSS: usize = 9;
    pub const LINKQUAL: usize = 10;
    pub const STATUS: usize = 11;
    pub const SETTING: usize = 12;
    pub const REACTRATE: usize = 13;
    pub const FRICTION: usize = 14;
    pub const POWER: usize = 15;
    pub const TIME: usize = 16;
    pub const VOLUME: usize = 17;
    pub const CLOCKTIME: usize = 18;
    pub const FILLTIME: usize = 19;
    pub const DRAINTIME: usize = 20;
    /// Number of fields (`MAXVAR`).
    pub const MAXVAR: usize = 21;
}

/// EPANET's "missing value" marker (`MISSING`, also `SET_CLOSED`).
pub const MISSING: f64 = -1.0e10;
