//! 第 6 节第 7 步：连接游戏后，逐项核对运行时类型与 `layouts.json`。
//!
//! 本 crate 不连接游戏。调用方（M6 组装应用时）从运行中的游戏取得每个逻辑类型的运行时
//! 事实，按 `layouts.json` 的约定整理后交给 [`check_runtime`]：
//! - 字段集合与布局生成时相同：全部有偏移的实例与静态字段，不含常量；
//! - 偏移采用 `layouts.json` 的约定：引用类型的实例偏移含对象头，值类型的实例偏移为未装箱
//!   偏移（运行时报告的装箱偏移须先减去对象头大小），静态字段为静态区内偏移。

use std::collections::BTreeMap;

use crate::data::LayoutsData;
use crate::error::{AdaptError, Step};

/// 运行时观察到的一个字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeField {
    /// 字段名。
    pub name: String,
    /// 偏移（约定见模块说明）。
    pub offset: i32,
    /// 元数据 token。
    pub token: u32,
    /// 是否静态。
    pub is_static: bool,
}

/// 运行时观察到的一个逻辑类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeType {
    /// 逻辑键。
    pub key: String,
    /// 运行时类的命名空间。
    pub namespace: String,
    /// 运行时类名。
    pub name: String,
    /// 字段。
    pub fields: Vec<RuntimeField>,
}

/// 第 7 步：`layouts.json` 中的每个逻辑类型都必须恰好有一条运行时记录，且类型名、命名空间
/// 相同，字段集合相同，每个字段的偏移、token 与静态标志一致。任何不一致都返回
/// [`Step::Runtime`] 的拒绝错误并指明类型与字段。
pub fn check_runtime(layouts: &LayoutsData, observed: &[RuntimeType]) -> Result<(), AdaptError> {
    let reject = |reason: String| AdaptError::rejected(Step::Runtime, reason);
    for ty in &layouts.types {
        let matches: Vec<&RuntimeType> = observed.iter().filter(|o| o.key == ty.key).collect();
        let runtime = match matches.as_slice() {
            [one] => *one,
            [] => return Err(reject(format!("缺少逻辑类型 {} 的运行时记录", ty.key))),
            _ => return Err(reject(format!("逻辑类型 {} 有多条运行时记录", ty.key))),
        };
        if runtime.namespace != ty.namespace || runtime.name != ty.name {
            return Err(reject(format!(
                "{}：运行时类型 {:?}.{:?} 与布局 {:?}.{:?} 不一致",
                ty.key, runtime.namespace, runtime.name, ty.namespace, ty.name
            )));
        }
        let mut fields: BTreeMap<&str, &RuntimeField> = BTreeMap::new();
        for field in &runtime.fields {
            if fields.insert(field.name.as_str(), field).is_some() {
                return Err(reject(format!(
                    "{}：运行时字段 {} 重复",
                    ty.key, field.name
                )));
            }
        }
        for expected in &ty.fields {
            let actual = fields
                .remove(expected.name.as_str())
                .ok_or_else(|| reject(format!("{}：运行时缺少字段 {}", ty.key, expected.name)))?;
            if actual.offset != expected.offset
                || actual.token != expected.token
                || actual.is_static != expected.is_static
            {
                return Err(reject(format!(
                    "{}.{}：运行时（偏移 {}，token 0x{:08X}，静态 {}）与布局（偏移 {}，token 0x{:08X}，静态 {}）不一致",
                    ty.key,
                    expected.name,
                    actual.offset,
                    actual.token,
                    actual.is_static,
                    expected.offset,
                    expected.token,
                    expected.is_static
                )));
            }
        }
        if let Some(extra) = fields.keys().next() {
            return Err(reject(format!(
                "{}：运行时多出布局中没有的字段 {extra}",
                ty.key
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::tests::sample;

    fn observed(layouts: &LayoutsData) -> Vec<RuntimeType> {
        layouts
            .types
            .iter()
            .map(|t| RuntimeType {
                key: t.key.clone(),
                namespace: t.namespace.clone(),
                name: t.name.clone(),
                fields: t
                    .fields
                    .iter()
                    .map(|f| RuntimeField {
                        name: f.name.clone(),
                        offset: f.offset,
                        token: f.token,
                        is_static: f.is_static,
                    })
                    .collect(),
            })
            .collect()
    }

    #[test]
    fn accepts_matching_and_rejects_every_difference() {
        let layouts = sample().layouts;
        let good = observed(&layouts);
        check_runtime(&layouts, &good).unwrap();

        type Mutation = Box<dyn Fn(&mut Vec<RuntimeType>)>;
        let mutations: Vec<Mutation> = vec![
            Box::new(|o| o[0].fields[1].offset += 8),
            Box::new(|o| o[0].fields[1].token += 1),
            Box::new(|o| o[0].fields[1].is_static = true),
            Box::new(|o| o[0].name = "Other".to_owned()),
            Box::new(|o| o[1].namespace = String::new()),
            Box::new(|o| {
                o[2].fields.pop();
            }),
            Box::new(|o| {
                o[2].fields.push(RuntimeField {
                    name: "Extra".to_owned(),
                    offset: 32,
                    token: 1,
                    is_static: false,
                });
            }),
            Box::new(|o| {
                o.remove(1);
            }),
            Box::new(|o| {
                let copy = o[0].clone();
                o.push(copy);
            }),
        ];
        for (i, mutate) in mutations.iter().enumerate() {
            let mut bad = good.clone();
            mutate(&mut bad);
            let error = check_runtime(&layouts, &bad).unwrap_err();
            assert_eq!(error.step(), Some(Step::Runtime), "变更 {i}");
        }
    }
}
